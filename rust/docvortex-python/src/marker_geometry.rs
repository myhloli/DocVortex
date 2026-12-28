//! 表注来源校验及字形准备批量读取当前行，不跨页面缓存文字、几何或认领结果。
use docvortex_core::geometry;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString};
use std::collections::HashMap;

/// 只建立来源到原行的映射，候选触及字形时再读取几何和文字。
#[pyfunction]
pub(super) fn marker_sources_owned<'py>(
    py: Python<'py>,
    lines: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyDict>> {
    let output = PyDict::new(py);
    for line in lines.try_iter()? {
        let line = line?;
        let source = line.getattr(pyo3::intern!(py, "source_index"))?;
        let list = match output.get_item(&source)? {
            Some(list) => list.cast_into::<PyList>()?,
            None => {
                let list = PyList::empty(py);
                output.set_item(&source, &list)?;
                list
            }
        };
        list.append(line)?;
    }
    Ok(output)
}

/// 表注统一使用原生坐标归一化与旋转，字符规范化只在本次输入内复用。
#[pyfunction]
pub(super) fn marker_glyphs_owned<'py>(
    py: Python<'py>,
    line: &Bound<'py, PyAny>,
    page: [f64; 2],
    angle: i32,
    normalizer: &Bound<'py, PyAny>,
    compact: &Bound<'py, PyAny>,
) -> PyResult<(Bound<'py, PyList>, Bound<'py, PyAny>)> {
    let text = line.getattr(pyo3::intern!(py, "text"))?;
    let chars = line.getattr(pyo3::intern!(py, "chars"))?;
    let output = PyList::empty(py);
    let mut features: HashMap<String, Option<Bound<'py, PyAny>>> = HashMap::new();
    for char in chars.cast::<PyList>()?.iter() {
        let char = char.cast::<PyDict>()?;
        let value = match char.get_item(pyo3::intern!(py, "char"))? {
            Some(value) if !value.is_none() => value.cast_into::<PyString>()?,
            _ => PyString::new(py, ""),
        };
        let Ok(raw) = value.to_str() else {
            // 含孤立代理项的字符串不满足 Python isprintable，按原规则跳过。
            continue;
        };
        let normalized = if let Some(feature) = features.get(raw) {
            feature.clone()
        } else {
            let feature = if value
                .call_method0(pyo3::intern!(py, "isprintable"))?
                .extract::<bool>()?
                && !value
                    .call_method0(pyo3::intern!(py, "isspace"))?
                    .extract::<bool>()?
            {
                Some(
                    normalizer
                        .call1(("NFKC", &value))?
                        .call_method0(pyo3::intern!(py, "casefold"))?,
                )
            } else {
                None
            };
            features.insert(raw.to_owned(), feature.clone());
            feature
        };
        let Some(normalized) = normalized else {
            continue;
        };
        let Some(raw_box) = char.get_item(pyo3::intern!(py, "bbox"))? else {
            continue;
        };
        let Some(bbox) = geometry::normalize(super::conversion::read_box(&raw_box), false) else {
            continue;
        };
        let bbox = geometry::rotate(bbox, page, angle);
        output.append((normalized, super::conversion::box_tuple(bbox)))?;
    }
    Ok((output, compact.call1((text,))?))
}
