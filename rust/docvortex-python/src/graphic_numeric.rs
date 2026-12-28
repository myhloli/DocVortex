//! 按原行顺序筛选数字图形文字，缓存只绑定当前文字，不保存几何和语义判断。
use docvortex_core::text_pipeline::{graphic_numeric_flags, UnicodeProperties};
use pyo3::prelude::*;
use pyo3::types::{PyList, PyString, PyTuple};

/// 原行与标题续行使用同一套数字判定，文字替换后完全重算。
#[pyfunction]
pub(super) fn graphic_numeric_lines<'py>(
    py: Python<'py>,
    lines: &Bound<'py, PyList>,
    mode: usize,
) -> PyResult<Bound<'py, PyList>> {
    if mode > 2 {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "invalid numeric mode",
        ));
    }
    let output = PyList::empty(py);
    let key = pyo3::intern!(py, "_graphic_numeric_features");
    for line in lines.iter() {
        let text = line.getattr(pyo3::intern!(py, "text"))?;
        let cache = line.getattr(key)?;
        let flags = if !cache.is_none() && cache.cast::<PyTuple>()?.get_item(0)?.is(&text) {
            cache.get_item(1)?.extract::<u8>()?
        } else {
            let raw = text.cast::<PyString>()?.to_str()?;
            let properties = if raw.is_ascii() {
                UnicodeProperties::default()
            } else {
                super::text_pipeline::text_properties(py, std::iter::once(raw))?
            };
            let flags = graphic_numeric_flags(raw, &properties);
            line.setattr(key, (&text, flags))?;
            flags
        };
        if flags & (1 << mode) != 0 {
            output.append(line)?;
        }
    }
    Ok(output)
}
