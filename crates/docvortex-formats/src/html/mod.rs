//! UTF 静态网页输入，从头部属性读取到正文筛选均使用同一解析器。
use super::{HtmlSourceContext, limit, markup::*};
use docvortex_schema::{DocumentError, FormatException::*, Result};
mod document;
mod metadata;
pub use metadata::read_html_properties;

/// HTML 特定资源预算错误保持独立类型。
fn too_large(message: impl Into<String>) -> DocumentError {
    DocumentError::format(HtmlResourceLimitError, message)
}
mod notes;
pub(crate) mod resources;
mod selector;

use crate::RawPages;
use docvortex_common::content::spans::text_spans;
use docvortex_schema::{DocumentProperties, RawBlock};
use serde_json::{Value, json};
pub type HtmlAnalysis = (RawPages, DocumentProperties, Vec<String>);

#[derive(Debug, Default, Clone, Copy)]
pub struct HtmlModel;
impl HtmlModel {
    /// 将完整静态 HTML 转换为无边界框的单页原始模型。
    pub fn predict(&self, data: &[u8], context: Option<&HtmlSourceContext>) -> Result<RawPages> {
        let document = document::prepare(document::parse(data, context)?);
        let mut resources = resources::Context::new(context, document.base.as_deref(), None);
        convert(document, &mut resources, context)
    }
}
/// 在同一棵未修改的树上先读静态属性，再处理正文与受限资源。
pub fn analyze(data: &[u8], context: Option<&HtmlSourceContext>) -> Result<HtmlAnalysis> {
    let tree = document::parse(data, context)?;
    let (props, warnings) = metadata::properties(&tree);
    let document = document::prepare(tree);
    let mut resources = resources::Context::new(context, document.base.as_deref(), None);
    Ok((convert(document, &mut resources, context)?, props, warnings))
}
/// HTML 和网页归档复用正文选择、可见性、脚注定位与投影预算。
fn convert(
    document: document::Document,
    resources: &mut resources::Context<'_>,
    context: Option<&HtmlSourceContext>,
) -> Result<RawPages> {
    let blocks = if let Some(blocks) = wire::decode(&document.tree, document.body, resources)? {
        blocks
    } else {
        ordinary(document, resources, context)?
    };
    let max = limit("html.converter.MAX_HTML_RENDERED_BYTES", 256 << 20);
    if serde_json::to_vec(&blocks)?.len() > max {
        return Err(too_large(format!(
            "HTML projection exceeds max_html_rendered_bytes={max}"
        )));
    }
    let rows = blocks
        .into_iter()
        .map(|b| match b {
            Value::Object(map) => Ok(map),
            _ => Err(docvortex_schema::invalid("Expected HTML block")),
        })
        .collect::<Result<Vec<RawBlock>>>()?;
    Ok(vec![rows])
}
/// 未标记普通网页依据可见语义抽取，缺少文档标题时补充显式标题。
fn ordinary(
    doc: document::Document,
    resources: &mut resources::Context<'_>,
    context: Option<&HtmlSourceContext>,
) -> Result<Vec<Value>> {
    let css = resources.stylesheet(&doc.styles)?;
    let (mut tree, root) = selector::select(&doc.tree, doc.body, &css);
    let root = notes::append(&mut tree, root, &doc.tree, doc.body, &css, resources);
    let key = context
        .and_then(|s| s.source_uri.as_deref())
        .filter(|s| !s.is_empty())
        .unwrap_or("html");
    resources.anchors = Anchors::new(&tree, root, &css, key, false);
    let mut projector = Projector::new(&tree, &css, resources);
    projector.single_title = true;
    let mut blocks = projector.convert(root)?;
    if !blocks.iter().any(|b| b["type"] == "doc_title")
        && let Some(title) = doc.title
    {
        blocks.insert(
            0,
            json!({"type":"doc_title","level":1,"content":text_spans(&title,&[])}),
        )
    }
    Ok(blocks)
}
mod wire;

use crate::mhtml::MhtmlArchive;
use docvortex_schema::Diagnostic;
/// 只解码主部件及网页元数据，邮件主题在网页没有标题时作为补充。
pub fn read_archive_properties(
    archive: &MhtmlArchive<'_>,
) -> Result<(DocumentProperties, Vec<String>)> {
    let (mut props, warnings) = read_html_properties(&archive.html, Some(&archive.source_context))?;
    if props.title.is_none() {
        props.title = archive.subject.clone()
    }
    Ok((props, warnings))
}
/// 只从实际保存的候选中恢复图片；已经可用的原图与数据 URI 保持不变。
fn restore_sources(doc: &mut document::Document, archive: &MhtmlArchive<'_>) {
    let tree = &mut doc.tree;
    let exists = |s: &str| archive.find(s, doc.base.as_deref()).is_some();
    for i in tree
        .elements(doc.body)
        .filter(|&i| name(&tree[i]) == "img")
        .collect::<Vec<_>>()
    {
        let src = tree[i].attr("src").unwrap_or("").trim();
        if src
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
            || exists(src)
        {
            continue;
        }
        let picture = tree.ancestors(i).find(|&p| name(&tree[p]) == "picture");
        let candidate = picture
            .into_iter()
            .flat_map(|p| tree.elements(p))
            .filter(|&s| name(&tree[s]) == "source")
            .chain([i])
            .filter_map(|s| tree[s].attr("srcset"))
            .flat_map(|s| s.split(','))
            .filter_map(|s| s.split_whitespace().next())
            .find(|s| exists(s))
            .map(str::to_owned);
        if let Some(src) = candidate {
            tree[i].attrs.insert("src".into(), src);
        }
    }
}
/// 使用归档专有的 URI、字符集与资源作用域，不向外部发起任何请求。
pub fn analyze_archive(
    bytes: &[u8],
    context: Option<&HtmlSourceContext>,
) -> Result<(RawPages, DocumentProperties, Vec<Diagnostic>)> {
    let mut archive = MhtmlArchive::new(bytes, context)?;
    let context = archive.source_context.clone();
    let tree = document::parse(&archive.html, Some(&context))?;
    let (mut props, warnings) = metadata::properties(&tree);
    if props.title.is_none() {
        props.title = archive.subject.clone()
    }
    let mut doc = document::prepare(tree);
    if doc.title.is_none() {
        doc.title = archive.subject.clone()
    }
    restore_sources(&mut doc, &archive);
    let mut resources =
        resources::Context::new(Some(&context), doc.base.as_deref(), Some(&mut archive));
    let pages = convert(doc, &mut resources, Some(&context))?;
    let diagnostics = warnings
        .into_iter()
        .map(|s| Diagnostic::new("read_metadata_failed", s, None))
        .chain(archive.diagnostics().iter().cloned())
        .collect();
    Ok((pages, props, diagnostics))
}
