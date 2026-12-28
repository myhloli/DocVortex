//! 表格选字按物理框确定归属，统一处理来源顺序、空白和辅助排版几何。
use docvortex_core::{
    geometry::{self, Box4},
    tables,
};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString};
use std::collections::HashMap;

use super::conversion::read_box;

/// 基线与字符共用表格原点以及旋转方向，不替缺失的基线猜测坐标。
fn origin(value: Option<Bound<'_, PyAny>>, table: Box4, angle: i32) -> Option<(f64, f64)> {
    let [x, y] = value?.extract::<[f64; 2]>().ok()?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let [u, v] = geometry::rotate_point(
        [x - table[0], y - table[1]],
        [table[2] - table[0], table[3] - table[1]],
        angle,
    );
    Some((u, v))
}

/// 缺少书写方向时沿用整表方向，非正交方向不提供排版框证据。
fn writing_angle(value: Option<Bound<'_, PyAny>>, angle: i32) -> Option<i32> {
    let Some(value) = value.filter(|v| !v.is_none()) else {
        return Some(0);
    };
    let degrees = value.extract::<f64>().ok()?.to_degrees();
    let relative = (degrees.rem_euclid(360.0) - angle as f64).rem_euclid(360.0);
    let cardinal = ((relative / 90.0).round_ties_even() as i32 * 90) % 360;
    (((relative - cardinal as f64 + 180.0).rem_euclid(360.0) - 180.0).abs() <= 0.1)
        .then_some(cardinal)
}

type Member<'py> = (i64, Bound<'py, PyDict>, Option<Box4>);

/// 用同一物理框成员筛选和稳定来源排序支持排版、空间文本与算法块。
fn ordered_members<'py>(
    py: Python<'py>,
    chars: &Bound<'py, PyAny>,
    table: Box4,
    angle: Option<i32>,
) -> PyResult<Vec<Member<'py>>> {
    let mut values = Vec::with_capacity(chars.len()?);
    let mut source = Vec::with_capacity(chars.len()?);
    for item in chars.try_iter()? {
        let item = item?.cast_into::<PyDict>()?;
        values.push(
            item.get_item(pyo3::intern!(py, "bbox"))?
                .as_ref()
                .and_then(read_box),
        );
        source.push(item);
    }
    let selected = py.detach(|| tables::select_boxes(values, table, angle));
    let mut members = Vec::with_capacity(selected.len());
    for (i, _, local) in selected {
        let index = source[i]
            .get_item(pyo3::intern!(py, "char_idx"))?
            .map(|v| v.extract::<i64>())
            .transpose()?
            .unwrap_or(i as i64);
        members.push((index, source[i].clone(), local));
    }
    members.sort_by_key(|&(index, _, _)| index);
    Ok(members)
}

/// 只返回源字符引用，保留显式空白和换行标记，不提前物化排版对象。
#[pyfunction]
pub(super) fn table_source_chars<'py>(
    py: Python<'py>,
    chars: &Bound<'py, PyAny>,
    table: Box4,
) -> PyResult<Bound<'py, PyList>> {
    let members = ordered_members(py, chars, table, None)?;
    PyList::new(py, members.into_iter().map(|(_, item, _)| item))
}

/// 单横笔画保留和相邻词间距共用表格原有的基本汉字范围。
#[pyfunction]
pub(super) fn table_contains_cjk(text: &str) -> bool {
    text.chars().any(|c| matches!(c, '\u{3400}'..='\u{9fff}'))
}

/// 批量筛选物理框后仅读取成员字段，避免为每张表重复转换整页的排版信息。
#[pyfunction]
pub(super) fn table_pending_glyphs_owned<'py>(
    py: Python<'py>,
    chars: &Bound<'py, PyAny>,
    table: Box4,
    angle: i32,
    normalizer: &Bound<'py, PyAny>,
    record_type: &Bound<'py, PyAny>,
    allocator: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyList>> {
    let members = ordered_members(py, chars, table, Some(angle))?;
    let keys = [
        pyo3::intern!(py, "glyph_id"),
        pyo3::intern!(py, "source_index"),
        pyo3::intern!(py, "text"),
        pyo3::intern!(py, "bbox"),
        pyo3::intern!(py, "explicit_space_before"),
        pyo3::intern!(py, "explicit_break_before"),
        pyo3::intern!(py, "writing_angle"),
        pyo3::intern!(py, "advance_bbox"),
        pyo3::intern!(py, "origin"),
    ];
    let output = PyList::empty(py);
    let mut cache = HashMap::<String, (bool, String)>::new();
    let mut pending_space = false;
    let mut pending_break = false;
    for (index, item, local) in members {
        let Some(text) = item
            .get_item(pyo3::intern!(py, "char"))?
            .filter(|v| !v.is_none())
        else {
            continue;
        };
        let text = text.cast::<PyString>()?.to_str()?;
        if text.is_empty() {
            continue;
        }
        if text == "\r" || text == "\n" {
            pending_break = true;
            pending_space = false;
            continue;
        }
        let (space, normalized) = if let Some(value) = cache.get(text) {
            value.clone()
        } else {
            let text_py = PyString::new(py, text);
            let space = text_py
                .call_method0(pyo3::intern!(py, "isspace"))?
                .extract::<bool>()?;
            let normalized = if space {
                String::new()
            } else {
                normalizer.call1((text_py,))?.extract::<String>()?
            };
            cache.insert(text.to_owned(), (space, normalized.clone()));
            (space, normalized)
        };
        if space {
            if !pending_break {
                pending_space = true;
            }
            continue;
        }
        let normalized_py = PyString::new(py, &normalized);
        if normalized.is_empty()
            || normalized_py
                .call_method0(pyo3::intern!(py, "isspace"))?
                .extract::<bool>()?
        {
            continue;
        }
        let Some(local) = local else {
            continue;
        };
        // 汉字单横笔画的墨迹框可能不足半点；字符存在时不能丢失小节号等正文。
        if local[3] - local[1] < 0.5 && !table_contains_cjk(&normalized) {
            continue;
        }
        let direction = writing_angle(item.get_item(pyo3::intern!(py, "writing_angle"))?, angle);
        let advance = if direction.is_some() {
            let raw = item
                .get_item(pyo3::intern!(py, "loose_bbox"))?
                .as_ref()
                .and_then(read_box);
            geometry::normalize(raw, false).and_then(|b| tables::local_box(b, table, angle))
        } else {
            None
        };
        let origin = origin(item.get_item(pyo3::intern!(py, "origin"))?, table, angle);
        let record = allocator.call1((record_type,))?;
        let fields: [Bound<'py, PyAny>; 9] = [
            output.len().into_pyobject(py)?.into_any(),
            index.into_pyobject(py)?.into_any(),
            normalized_py.into_any(),
            super::conversion::box_tuple(local)
                .into_pyobject(py)?
                .into_any(),
            pending_space.into_pyobject(py)?.to_owned().into_any(),
            pending_break.into_pyobject(py)?.to_owned().into_any(),
            direction.into_pyobject(py)?.into_any(),
            advance
                .map(super::conversion::box_tuple)
                .into_pyobject(py)?
                .into_any(),
            origin.into_pyobject(py)?.into_any(),
        ];
        for (key, value) in keys.iter().zip(&fields) {
            super::text_projection::set_frozen_slot(py, &record, key, value)?;
        }
        output.append(record)?;
        pending_space = false;
        pending_break = false;
    }
    Ok(output)
}
