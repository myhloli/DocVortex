//! 将当前字符字典转换为快照内核可直接读取的字符记录。
use docvortex_core::{
    text_snapshot::{Character, Font, TextSnapshot},
    text_spacing as spacing,
};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyString};
use std::collections::{HashMap, HashSet};

/// 只查询宿主解释器的非 ASCII 字母和十进制数字，中文排除范围由内核统一定义。
pub(super) fn categories(
    py: Python<'_>,
    values: impl Iterator<Item = char>,
) -> PyResult<(HashSet<char>, HashSet<char>)> {
    let mut letters = HashSet::new();
    let mut decimals = HashSet::new();
    let mut seen = HashSet::new();
    for c in values {
        if c.is_ascii() || spacing::is_cjk(c) || !seen.insert(c) {
            continue;
        }
        let value = PyString::new(py, &c.to_string());
        if value
            .call_method0(pyo3::intern!(py, "isdecimal"))?
            .is_truthy()?
        {
            decimals.insert(c);
            letters.insert(c);
        } else if value
            .call_method0(pyo3::intern!(py, "isalpha"))?
            .is_truthy()?
        {
            letters.insert(c);
        }
    }
    Ok((letters, decimals))
}

/// 优先使用来源侧表，明确的空值仍代表缺少证据。
fn coordinates<const N: usize>(
    ch: &Bound<'_, PyDict>,
    index: usize,
    side: Option<&Bound<'_, PyAny>>,
    key: &Bound<'_, PyString>,
) -> PyResult<Option<[f64; N]>> {
    if let Some(side) = side {
        let value = if let Ok(dict) = side.cast::<PyDict>() {
            dict.get_item(index)?
        } else if side.contains(index)? {
            Some(side.get_item(index)?)
        } else {
            None
        };
        if let Some(value) = value {
            return Ok(value.extract().ok());
        }
    }
    Ok(ch.get_item(key)?.and_then(|value| value.extract().ok()))
}

/// 将当前行或表格字符一次转成原生记录，按传入顺序返回需要插入和忽略的空格位置。
#[pyfunction]
#[pyo3(signature = (chars, tight_bboxes=None, origins=None))]
pub(super) fn text_spacing(
    py: Python<'_>,
    chars: &Bound<'_, PyAny>,
    tight_bboxes: Option<&Bound<'_, PyAny>>,
    origins: Option<&Bound<'_, PyAny>>,
) -> PyResult<(Vec<usize>, Vec<usize>, Vec<usize>)> {
    let data = character_records(py, chars, tight_bboxes, origins, false)?;
    let (letters, decimals) = categories(py, data.chars.iter().flat_map(|c| c.text.chars()))?;
    Ok(spacing::boundaries(&data, &letters, &decimals))
}

/// 字典输入复用快照字符契约，只有去重需要访问完整来源和可见性字段。
pub(super) fn character_records(
    py: Python<'_>,
    chars: &Bound<'_, PyAny>,
    tight_bboxes: Option<&Bound<'_, PyAny>>,
    origins: Option<&Bound<'_, PyAny>>,
    dedup: bool,
) -> PyResult<TextSnapshot> {
    let mut data = TextSnapshot {
        chars: Vec::with_capacity(chars.len()?),
        fonts: Vec::new(),
        extended: true,
        visible_only: false,
    };
    let mut font_ids = HashMap::new();
    let mut font_keys = HashMap::new();
    for value in chars.try_iter()? {
        let ch = value?.cast_into::<PyDict>()?;
        let text = ch
            .get_item(pyo3::intern!(py, "char"))?
            .and_then(|s| s.extract::<String>().ok())
            .unwrap_or_default();
        let index = ch
            .get_item(pyo3::intern!(py, "char_idx"))?
            .and_then(|i| i.extract::<usize>().ok())
            .unwrap_or(usize::MAX);
        let raw_font = ch.get_item(pyo3::intern!(py, "font"))?;
        let raw_font = raw_font.as_ref().and_then(|v| v.cast::<PyDict>().ok());
        let identity = raw_font.map_or(0, |f| f.as_ptr() as usize);
        let font = if let Some(&id) = font_ids.get(&identity) {
            id
        } else {
            let (name, flags, size, weight) = if let Some(font) = raw_font {
                (
                    font.get_item(pyo3::intern!(py, "name"))?
                        .and_then(|v| v.extract::<String>().ok())
                        .unwrap_or_default(),
                    font.get_item(pyo3::intern!(py, "flags"))?
                        .and_then(|v| v.extract::<i32>().ok())
                        .unwrap_or(0),
                    font.get_item(pyo3::intern!(py, "size"))?
                        .and_then(|v| v.extract::<f64>().ok())
                        .unwrap_or(0.0),
                    font.get_item(pyo3::intern!(py, "weight"))?
                        .and_then(|v| v.extract::<f64>().ok()),
                )
            } else {
                (String::new(), 0, 0.0, None)
            };
            let key = (name, flags, size.to_bits(), weight.map(f64::to_bits));
            let id = *font_keys.entry(key).or_insert_with_key(|key| {
                let id = data.fonts.len();
                data.fonts.push(Font {
                    name: key.0.clone(),
                    name_id: id,
                    flags,
                    size,
                    weight: weight.unwrap_or_default() as i32,
                });
                id
            });
            font_ids.insert(identity, id);
            id
        };
        let tight = coordinates(&ch, index, tight_bboxes, pyo3::intern!(py, "tight_bbox"))?;
        let bbox = if let Some(b) = tight.filter(|_| !dedup) {
            b
        } else if let Some(b) = ch.get_item(pyo3::intern!(py, "bbox"))? {
            super::conversion::read_box(&b).unwrap_or_default()
        } else {
            [0.0; 4]
        };
        let (rotation, sources, visible, mode) = if dedup {
            (
                ch.get_item(pyo3::intern!(py, "rotation"))?
                    .map(|v| v.extract())
                    .transpose()?
                    .unwrap_or(0.0_f64),
                ch.get_item(pyo3::intern!(py, "source_indices"))?
                    .map(|v| v.extract())
                    .transpose()?
                    .unwrap_or_else(|| vec![index]),
                ch.get_item(pyo3::intern!(py, "text_is_visible"))?
                    .and_then(|v| v.extract().ok()),
                ch.get_item(pyo3::intern!(py, "text_render_mode"))?
                    .and_then(|v| v.extract().ok()),
            )
        } else {
            (0.0, Vec::new(), None, None)
        };
        data.chars.push(Character {
            text,
            index,
            font,
            bbox,
            tight,
            origin: coordinates(&ch, index, origins, pyo3::intern!(py, "origin"))?,
            writing_angle: ch
                .get_item(pyo3::intern!(py, "writing_angle"))?
                .and_then(|v| v.extract().ok())
                .unwrap_or(if dedup { -rotation } else { f64::NAN }),
            generated: ch
                .get_item(pyo3::intern!(py, "is_generated"))?
                .and_then(|v| v.extract().ok()),
            object: ch
                .get_item(pyo3::intern!(py, "text_object_id"))?
                .and_then(|v| v.extract().ok()),
            sources,
            code: 0,
            rotation,
            loose: None,
            visible,
            mode,
        });
    }
    Ok(data)
}
