//! EPUB 2 / 3，按 OPF 书脊保留逻辑页并统一收集跨章节链接。
use super::{limit, markup::*};
use docvortex_schema::{DocumentError, DocumentProperties, FormatException::*, Result};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
mod chapters;
mod package;
mod properties;
mod xml;
use crate::RawPages;
use package::Book;

/// EPUB 包装错误统一保留所属文档格式。
fn malformed(problem: impl std::fmt::Display) -> DocumentError {
    DocumentError::format(EpubParseError, format!("Malformed EPUB package: {problem}"))
}
/// 加密声明和实际被读取的密文使用同一错误分类。
fn encrypted(problem: impl Into<String>) -> DocumentError {
    DocumentError::format(EpubEncryptedError, problem)
}
/// 资源超限必须穿透章节容错。
fn large(problem: impl std::fmt::Display) -> DocumentError {
    DocumentError::format(
        EpubResourceLimitError,
        format!("EPUB resource limit exceeded: {problem}"),
    )
}
#[derive(Debug, Default, Clone, Copy)]
pub struct EpubModel;
impl EpubModel {
    /// 按书脊顺序读取整本电子书，包括非线性章节和无法独立解码的占位页。
    pub fn predict(&self, data: &[u8]) -> Result<RawPages> {
        chapters::convert(&mut Book::open(data)?)
    }
}
/// 仅读取容器和 OPF 的属性，不触发正文及图片解码。
pub fn read_epub_properties(data: &[u8]) -> Result<(DocumentProperties, Vec<String>)> {
    let book = Book::open(data)?;
    Ok((book.properties, book.warnings))
}
/// 使用同一受限包读取器将正文与属性传给文档分析入口。
pub fn analyze(data: &[u8]) -> Result<(RawPages, DocumentProperties, Vec<String>)> {
    let mut book = Book::open(data)?;
    let pages = chapters::convert(&mut book)?;
    Ok((pages, book.properties, book.warnings))
}
#[cfg(test)]
mod tests;
