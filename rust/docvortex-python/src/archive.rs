//! 持有原生 MIME 索引，确保重复引用和跨资源限制在整个归档内一致。
use crate::sdk::{decode, err};
use docvortex::formats::mhtml::MhtmlArchive;
use pyo3::prelude::*;
use serde_json::json;
use std::sync::Mutex;

#[pyclass(frozen)]
struct NativeArchive(Mutex<MhtmlArchive<'static>>);
type Part = (usize, usize, String, Vec<u8>);

#[pymethods]
impl NativeArchive {
    /// 构造时即校验并解码根文档，外部不需延长输入缓冲的寿命。
    #[new]
    fn new(py: Python<'_>, data: &[u8], context: &str) -> PyResult<Self> {
        let ctx = decode::<Option<docvortex::HtmlSourceContext>>(context)?;
        py.detach(move || {
            MhtmlArchive::new(data, ctx.as_ref()).map(|a| Self(Mutex::new(a.into_owned())))
        })
        .map_err(err)
    }
    /// 按来源上下文恢复网页入口与归档标题。
    fn metadata(&self) -> String {
        let archive = self.0.lock().unwrap();
        json!([
            archive.source_context,
            archive.subject,
            archive.diagnostics()
        ])
        .to_string()
    }
    /// 返回可在当前归档内重用的部件编号。
    #[pyo3(signature=(reference,base))]
    fn find(&self, reference: Option<&str>, base: Option<&str>) -> Option<Part> {
        let archive = self.0.lock().unwrap();
        let part = match reference {
            Some(value) => archive.find(value, base)?,
            None => archive.root(),
        };
        let (id, scope, headers) = archive.part_headers(part)?;
        Some((id, scope, part.source_uri().into(), headers.to_vec()))
    }
    /// 累积同一归档的资源解码预算。
    fn decode(&self, id: usize) -> PyResult<Vec<u8>> {
        let archive = self.0.lock().unwrap();
        let part = archive
            .part_by_index(id)
            .ok_or_else(|| pyo3::exceptions::PyValueError::new_err("Missing MHTML part"))?;
        archive.decode(part).map(|v| v.to_vec()).map_err(err)
    }
    /// 由原生归档按引用和诊断类型去重。
    fn report(&self, code: &str, reference: &str) -> String {
        let mut archive = self.0.lock().unwrap();
        archive.report(code, reference);
        json!(archive.diagnostics()).to_string()
    }
}

/// 注册持有归档索引的 Python 类型。
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<NativeArchive>()
}
