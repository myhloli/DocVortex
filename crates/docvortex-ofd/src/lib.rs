//! OFD 版式文档。包、页面场景和阅读顺序投影相互独立，元数据读取不展开正文资源。
#![forbid(unsafe_code)]
mod metadata;
mod package;
use docvortex_formats::limit;
use docvortex_schema::{DocumentError, FormatException, Result};
pub use metadata::read_ofd_properties;

/// 保留原版专有异常与用户可见的原始消息。
fn parse_error(msg: impl Into<String>) -> DocumentError {
    DocumentError::format(FormatException::OfdParseError, msg)
}
/// 归一化有损坏成员的 OFD 包错误。
fn malformed(msg: impl std::fmt::Display) -> DocumentError {
    parse_error(format!("Malformed OFD package: {msg}"))
}
/// 标记资源限额，外层不可按缺失可选成员吞掉该异常。
fn exceeded(msg: impl std::fmt::Display) -> DocumentError {
    DocumentError::format(
        FormatException::OfdResourceLimitError,
        format!("OFD resource limit exceeded: {msg}"),
    )
}
mod assembly;
mod fonts;
mod geometry;
mod images;
mod path;
mod reading;
mod resources;
mod scene;
mod table;
#[cfg(test)]
mod tests;
mod text;
mod vector;

#[derive(Debug, Default)]
pub struct OfdModel {
    pub diagnostics: Vec<docvortex_schema::Diagnostic>,
}
impl OfdModel {
    /// 对完整 OFD 内容按物理页预测。新调用总会清空上次诊断，异常不暴露未完成页。
    pub fn predict(&mut self, data: &[u8]) -> Result<docvortex_formats::RawPages> {
        self.diagnostics.clear();
        let mut scenes = scene::build(data)?;
        let diagnostics = scenes
            .iter_mut()
            .flat_map(|s| std::mem::take(&mut s.diagnostics))
            .collect();
        let pages = reading::project(scenes)?;
        self.diagnostics = diagnostics;
        Ok(pages)
    }
}
