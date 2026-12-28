//! 字重采样与粗体回写只读取本次的字符及侧表，兼容重新排版、修复过的页面。
use docvortex_core::rule_graphics;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PySet, PyString};
use std::collections::HashMap;

/// 同一次调用里共享的字体字典只转换一次，不跨页面持有缓存。
fn font_key<'py>(
    ch: &Bound<'py, PyDict>,
    metadata: &Bound<'py, PyAny>,
    cache: &mut HashMap<usize, Bound<'py, PyAny>>,
) -> PyResult<Bound<'py, PyAny>> {
    let id = ch
        .get_item(pyo3::intern!(ch.py(), "font"))?
        .map_or(0, |v| v.as_ptr() as usize);
    if let Some(value) = cache.get(&id) {
        return Ok(value.clone());
    }
    let value = metadata.call1((ch,))?;
    cache.insert(id, value.clone());
    Ok(value)
}

/// 以当前字形而非历史快照为准，先筛选可比较的正体字母，再按规范化字体采样。
#[pyfunction]
pub(super) fn glyph_font_groups<'py>(
    py: Python<'py>,
    lines: &Bound<'py, PyAny>,
    tight: &Bound<'py, PyDict>,
    metadata: &Bound<'py, PyAny>,
    styles: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyList>> {
    let mut cache = HashMap::new();
    let fonts = PyDict::new(py);
    let mut keys = Vec::new();
    let mut samples = Vec::new();
    for line in lines.try_iter()? {
        let line = line?;
        if line.getattr(pyo3::intern!(py, "angle"))?.extract::<i32>()? != 0 {
            continue;
        }
        for ch in line.getattr(pyo3::intern!(py, "chars"))?.try_iter()? {
            let ch = ch?.cast_into::<PyDict>()?;
            let Some(text) = ch.get_item(pyo3::intern!(py, "char"))? else {
                continue;
            };
            let Some(letter) = text
                .cast::<PyString>()
                .ok()
                .and_then(|t| t.to_str().ok())
                .filter(|t| t.len() == 1 && t.as_bytes()[0].is_ascii_alphabetic())
                .map(|t| t.as_bytes()[0])
            else {
                continue;
            };
            let key = font_key(&ch, metadata, &mut cache)?;
            let id = if let Some(id) = fonts.get_item(&key)? {
                id.extract::<Option<usize>>()?
            } else {
                let flags = key.get_item(1)?.extract::<i64>()?;
                let id = if flags & (1 << 6) != 0
                    || styles
                        .call1(key.cast::<pyo3::types::PyTuple>()?)?
                        .contains("bold")?
                {
                    None
                } else {
                    keys.push(key.clone());
                    Some(keys.len() - 1)
                };
                fonts.set_item(&key, id)?;
                id
            };
            let Some(id) = id else { continue };
            let side = match ch.get_item(pyo3::intern!(py, "char_idx"))? {
                Some(index) => tight.get_item(index)?,
                None => None,
            };
            let bbox = match side.filter(|b| !b.is_none()) {
                Some(b) => Some(b),
                None => ch.get_item(pyo3::intern!(py, "tight_bbox"))?,
            };
            if let Some(b) = bbox
                .and_then(|value| value.extract::<[f64; 4]>().ok())
                .and_then(|b| docvortex_core::geometry::normalize(Some(b), true))
            {
                samples.push((id, letter, b));
            }
        }
    }
    let output = PyList::empty(py);
    for (id, count, letters) in py.detach(|| rule_graphics::glyph_font_groups(samples)) {
        output.append((&keys[id], count, letters))?;
    }
    Ok(output)
}

/// 使用同一套字体键命中所有粗体位置，保留完整行内顺序。
#[pyfunction]
pub(super) fn glyph_bold_indices_owned(
    lines: &Bound<'_, PyAny>,
    bold: &Bound<'_, PySet>,
    metadata: &Bound<'_, PyAny>,
) -> PyResult<Vec<(usize, Vec<usize>)>> {
    let mut cache = HashMap::new();
    let mut output = Vec::new();
    for (row, line) in lines.try_iter()?.enumerate() {
        let mut indices = Vec::new();
        for (index, ch) in line?
            .getattr(pyo3::intern!(lines.py(), "chars"))?
            .try_iter()?
            .enumerate()
        {
            if bold.contains(font_key(ch?.cast::<PyDict>()?, metadata, &mut cache)?)? {
                indices.push(index);
            }
        }
        if !indices.is_empty() {
            output.push((row, indices));
        }
    }
    Ok(output)
}
