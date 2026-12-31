//! 元数据读取不触发正文、图片和外部样式解析。
use super::*;
use docvortex_common::properties::{property_date, property_text};
use docvortex_schema::{DocumentProperties, PageCountKind};
use std::collections::HashMap;

/// 从独立 HTML 字节读取显式文档属性，按原始声明顺序保留多值字段。
pub fn read_html_properties(
    bytes: &[u8],
    context: Option<&HtmlSourceContext>,
) -> Result<(DocumentProperties, Vec<String>)> {
    Ok(properties(&document::parse(bytes, context)?))
}
/// 在同一 DOM 上读取标准标签、Dublin Core 和 Open Graph 属性。
pub(super) fn properties(tree: &Markup) -> (DocumentProperties, Vec<String>) {
    let mut warnings = vec![];
    let mut values = HashMap::<String, Vec<String>>::new();
    let mut title = None;
    let root = tree.find(ROOT, "html").unwrap_or(ROOT);
    for i in tree.elements(root) {
        let n = &tree[i];
        let tag = name(n);
        if !matches!(tag, "title" | "meta")
            || tree
                .ancestors(i)
                .any(|a| matches!(name(&tree[a]), "body" | "script" | "template" | "noscript"))
        {
            continue;
        }
        if tag == "title" {
            if title.is_none() {
                title = property_text(&tree.text(i, " ", false))
            }
        } else if let Some(value) = n.attr("content").and_then(property_text) {
            let key = ["name", "property", "http-equiv"]
                .iter()
                .find_map(|k| n.attr(k).filter(|v| !v.is_empty()))
                .unwrap_or("")
                .to_lowercase();
            values.entry(key).or_default().push(value)
        }
    }
    let all = |keys: &[&str]| {
        keys.iter()
            .find_map(|&k| values.get(k))
            .cloned()
            .unwrap_or_default()
    };
    let first = |keys: &[&str]| all(keys).into_iter().next();
    let lang = tree[root]
        .attr("lang")
        .or_else(|| tree[root].attr("xml:lang"))
        .filter(|s| !s.is_empty());
    let mut props = DocumentProperties {
        title: title.or_else(|| first(&["dc.title", "dcterms.title", "og:title"])),
        authors: all(&["author", "dc.creator", "dcterms.creator", "article:author"]),
        subject: first(&["subject", "dc.subject", "dcterms.subject"]),
        keywords: all(&["keywords", "dc.subject", "article:tag"]),
        description: first(&[
            "description",
            "dc.description",
            "dcterms.description",
            "og:description",
        ]),
        languages: lang
            .map(|s| vec![s.to_owned()])
            .unwrap_or_else(|| all(&["language", "content-language", "dc.language", "og:locale"])),
        identifiers: all(&["dc.identifier", "dcterms.identifier", "og:url"]),
        publisher: first(&["publisher", "dc.publisher", "dcterms.publisher"]),
        creator_application: first(&["generator"]),
        created_at: first(&["dcterms.created", "dc.date.created"])
            .and_then(|s| property_date(&s, &mut warnings)),
        modified_at: first(&[
            "dcterms.modified",
            "dc.date.modified",
            "article:modified_time",
        ])
        .and_then(|s| property_date(&s, &mut warnings)),
        page_count: Some(1),
        page_count_kind: Some(PageCountKind::Logical),
        ..Default::default()
    };
    props.normalize();
    (props, warnings)
}
