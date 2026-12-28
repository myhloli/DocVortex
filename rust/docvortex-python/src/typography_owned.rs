//! 合并行的排版统计直接读取普通字形记录，只在本次调用复用字体与 Unicode 分类。
use docvortex_core::{geometry, statistics};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyInt, PyList, PyString, PyTuple};
use std::collections::HashMap;

type OwnedTypography<'py> = (statistics::Typography, Option<Bound<'py, PyTuple>>);

use super::conversion::read_box;

/// 字体未提供有效标志时按没有显式标志处理。
pub(super) fn font_flags(value: Option<Bound<'_, PyAny>>) -> i64 {
    value.and_then(|v| v.extract().ok()).unwrap_or_default()
}

/// 只有正的有限字重才能作为排版证据。
pub(super) fn font_weight(value: Option<Bound<'_, PyAny>>) -> Option<f64> {
    value?
        .extract::<f64>()
        .ok()
        .filter(|weight| weight.is_finite() && *weight > 0.0)
}

/// 逐行读取当前状态并聚合自有数值；字体族仍由原 Python 规则计算，结果不跨行缓存。
#[pyfunction]
pub(super) fn typography_owned<'py>(
    py: Python<'py>,
    line: &Bound<'py, PyAny>,
    size: geometry::Size,
    glyph_flags: &Bound<'_, PyAny>,
    family_name: &Bound<'_, PyAny>,
) -> PyResult<Option<OwnedTypography<'py>>> {
    if size.iter().any(|v| !v.is_finite()) {
        return Ok(None);
    }
    let raw_angle = line.getattr(pyo3::intern!(py, "angle"))?;
    let angle = raw_angle.extract::<f64>()?;
    if ![0.0, 90.0, 180.0, 270.0].contains(&angle) {
        return Ok(None);
    }
    let Some(line_box) = read_box(&line.getattr(pyo3::intern!(py, "bbox"))?) else {
        return Ok(None);
    };
    let local = geometry::rotate(line_box, size, angle as i32);
    let fallback_height = if local[3] - local[1] > 0.1 {
        local[3] - local[1]
    } else {
        0.1
    };
    let raw_chars = line.getattr(pyo3::intern!(py, "chars"))?;
    let chars = raw_chars.cast::<PyList>()?;
    let mut boxes = Vec::with_capacity(chars.len());
    let mut fonts = Vec::with_capacity(chars.len());
    let mut weights = Vec::with_capacity(chars.len());
    let mut signatures = Vec::new();
    let mut signature_objects = Vec::new();
    let mut signature_ids = HashMap::new();
    let mut font_cache = HashMap::new();
    let mut text_cache = HashMap::new();
    for char in chars.iter() {
        let char = char.cast::<PyDict>()?;
        let text = match char.get_item(pyo3::intern!(py, "char"))? {
            None => PyString::new(py, ""),
            Some(text) if text.is_none() => PyString::new(py, ""),
            Some(text) => text.cast_into::<PyString>()?,
        };
        let Ok(raw_text) = text.to_str() else {
            return Ok(None);
        };
        let keep = if raw_text.is_ascii() {
            // Python 空字符串 isprintable 为真、isspace 为假，不能把空字形从统计中移除。
            raw_text.bytes().all(|v| (32..=126).contains(&v))
                && (raw_text.is_empty() || raw_text.bytes().any(|v| v != 32))
        } else if let Some(keep) = text_cache.get(raw_text) {
            *keep
        } else {
            let keep = glyph_flags.call1((&text,))?.extract::<u8>()? & 1 != 0;
            text_cache.insert(raw_text.to_owned(), keep);
            keep
        };
        let bbox = if keep {
            let raw = char
                .get_item(pyo3::intern!(py, "bbox"))?
                .unwrap_or_else(|| py.None().into_bound(py));
            let bbox = read_box(&raw);
            geometry::clip(geometry::normalize(bbox, false), size)
                .map(|b| geometry::rotate(b, size, angle as i32))
        } else {
            None
        };
        boxes.push(bbox);
        if bbox.is_none() {
            fonts.push(None);
            weights.push(None);
            continue;
        }
        let font = char.get_item(pyo3::intern!(py, "font"))?;
        let (identifier, weight) = if let Some(font) = font.filter(|v| !v.is_none()) {
            let font = font.cast_into::<PyDict>()?;
            let key = font.as_ptr() as usize;
            if let Some((_, identifier, weight)) = font_cache.get(&key) {
                (*identifier, *weight)
            } else {
                let raw_name = font.get_item(pyo3::intern!(py, "name"))?;
                let name = match raw_name.as_ref() {
                    None => String::new(),
                    Some(name) if name.is_none() => String::new(),
                    Some(name) => {
                        let Ok(name) = name.cast_exact::<PyString>() else {
                            return Ok(None);
                        };
                        let Ok(name) = name.to_str() else {
                            return Ok(None);
                        };
                        name.to_owned()
                    }
                };
                let (identifier, weight) = if name.is_empty() {
                    (None, None)
                } else {
                    let flags = font_flags(font.get_item(pyo3::intern!(py, "flags"))?);
                    let signature = (name, flags);
                    let identifier = if let Some(index) = signature_ids.get(&signature) {
                        *index
                    } else {
                        let index = signatures.len();
                        let raw_flags = font.get_item(pyo3::intern!(py, "flags"))?;
                        let flag_object = match raw_flags {
                            Some(value) if value.is_exact_instance_of::<PyInt>() => value,
                            _ => flags.into_pyobject(py)?.into_any(),
                        };
                        signature_objects.push(PyTuple::new(py, [raw_name.unwrap(), flag_object])?);
                        signature_ids.insert(signature.clone(), index);
                        signatures.push(signature);
                        index
                    };
                    let weight = font_weight(font.get_item(pyo3::intern!(py, "weight"))?);
                    (Some(identifier), weight)
                };
                font_cache.insert(key, (font, identifier, weight));
                (identifier, weight)
            }
        } else {
            (None, None)
        };
        fonts.push(identifier);
        weights.push(weight);
    }
    let mut families = Vec::with_capacity(signatures.len());
    let mut family_ids = HashMap::new();
    for signature in &signatures {
        let family = family_name.call1((signature.clone(),))?;
        families.push(if family.is_none() {
            None
        } else {
            let name = family.extract::<String>()?;
            let next = family_ids.len();
            Some(*family_ids.entry(name).or_insert(next))
        });
    }
    let result = py
        .detach(move || statistics::typography(boxes, fonts, weights, &families, fallback_height));
    Ok(result.map(|metrics| {
        let signature = metrics.2.map(|winner| signature_objects[winner].clone());
        (metrics, signature)
    }))
}
