//! 将已有字典接入页面快照的去重流程，原始字符和字形框保持只读。
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyTuple};
use std::collections::HashMap;

/// 仅对文本或来源变更的字符创建新字典，未修改成员直接复用原对象。
#[pyfunction]
pub(super) fn deduplicated_glyphs<'py>(
    py: Python<'py>,
    chars: &Bound<'py, PyList>,
) -> PyResult<Bound<'py, PyList>> {
    let data = super::characters::character_records(py, chars, None, None, true)?;
    let mut properties = HashMap::new();
    super::snapshot::prepare_properties(
        py,
        data.chars
            .iter()
            .flat_map(|ch| ch.text.chars().map(|c| c.to_string())),
        &mut properties,
    )?;
    let mut inputs = HashMap::new();
    for (i, ch) in data.chars.iter().enumerate() {
        if ch.index == usize::MAX || inputs.insert(ch.index, i).is_some() {
            return Err(pyo3::exceptions::PyValueError::new_err(
                "invalid or repeated character source",
            ));
        }
    }
    let output = PyList::empty(py);
    for glyph in super::snapshot::deduplicated_glyphs(py, data.chars, properties)? {
        let members = PyList::empty(py);
        for ch in glyph.chars {
            let value = chars.get_item(inputs[&ch.index])?.cast_into::<PyDict>()?;
            let changed = value
                .get_item("char")?
                .is_none_or(|s| !s.eq(&ch.text).unwrap_or(false))
                || value.get_item("source_indices")?.map_or_else(
                    || ch.sources != [ch.index],
                    |sources| sources.extract::<Vec<usize>>().ok().as_ref() != Some(&ch.sources),
                );
            if changed {
                let updated = value.copy()?;
                updated.set_item("char", ch.text)?;
                updated.set_item("source_indices", PyTuple::new(py, ch.sources)?)?;
                members.append(updated)?;
            } else {
                members.append(value)?;
            }
        }
        let bbox = if let Some(b) = glyph.bbox {
            let raw = members.get_item(0)?.get_item("bbox")?;
            let raw = raw.getattr("bbox").unwrap_or(raw);
            Some(super::geometry::shared_coordinates(py, b, &[raw])?)
        } else {
            None
        };
        output.append((members, bbox, glyph.text, glyph.angle))?;
    }
    Ok(output)
}
