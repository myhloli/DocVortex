//! ODF 元数据。ODT 仅使用文档声明的页数，电子表格和演示文稿使用可见子故事数。
use super::*;
use docvortex_common::properties::property_date;
/// 保留可选元数据的读取警告，资源超限仍为硬错误。
pub fn read_odf_properties(
    data: &[u8],
    suffix: FileSuffix,
) -> Result<(DocumentProperties, Vec<String>)> {
    with_document(data, suffix, |pkg, styles, body| {
        let mut warnings = vec![];
        let source = pkg.meta();
        let meta = match source
            .as_ref()
            .map_err(Clone::clone)
            .and_then(|s| package::parse(s.as_deref(), "meta.xml", true))
        {
            Ok(doc) => doc,
            Err(e) if e.format == Some(Exception::OdfResourceLimitError) => return Err(e),
            Err(e) => {
                warnings.push(format!("ODF meta.xml: {e}"));
                None
            }
        };
        let root = meta.as_ref().map(Document::root_element);
        let text = |n: Node<'_, '_>| {
            let v = n.value().trim().to_owned();
            (!v.is_empty()).then_some(v)
        };
        let first = |ns: &str, key: &str| root.and_then(|r| r.find(ns, key)).and_then(text);
        let all = |ns: &str, key: &str| {
            root.into_iter()
                .flat_map(|r| r.descendants())
                .filter(|n| n.has_tag_name((ns, key)))
                .filter_map(text)
                .collect::<Vec<_>>()
        };
        let (count, kind) = match suffix {
            FileSuffix::Odt => (
                root.and_then(|r| r.find(META, "document-statistic"))
                    .and_then(|n| n.attr(META, "page-count").trim().parse::<usize>().ok())
                    .filter(|v| *v > 0)
                    .map(|v| v.min(10000)),
                PageCountKind::Declared,
            ),
            FileSuffix::Odp => (
                Some(
                    body.children()
                        .filter(|n| n.has_tag_name((DRAW, "page")) && styles.slide(*n))
                        .count(),
                ),
                PageCountKind::Slide,
            ),
            _ => (
                Some(
                    body.children()
                        .filter(|n| n.has_tag_name((TABLE, "table")) && styles.sheet(*n))
                        .count(),
                ),
                PageCountKind::Sheet,
            ),
        };
        let mut authors = all(DC, "creator");
        if authors.is_empty() {
            authors = all(META, "initial-creator")
        }
        Ok((
            DocumentProperties {
                title: first(DC, "title"),
                authors,
                subject: first(DC, "subject"),
                keywords: all(META, "keyword"),
                description: first(DC, "description"),
                languages: all(DC, "language"),
                identifiers: all(DC, "identifier"),
                publisher: first(DC, "publisher"),
                created_at: first(META, "creation-date")
                    .and_then(|v| property_date(&v, &mut warnings)),
                modified_at: first(DC, "date").and_then(|v| property_date(&v, &mut warnings)),
                creator_application: first(META, "generator"),
                page_count: count,
                page_count_kind: count.map(|_| kind),
                ..Default::default()
            },
            warnings,
        ))
    })
}
