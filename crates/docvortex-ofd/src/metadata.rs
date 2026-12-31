use super::{
    package::{Archive, Element},
    *,
};
use docvortex_common::properties::{property_date, property_values};
use docvortex_schema::{DocumentProperties, PageCountKind};
use std::collections::HashMap;

/// 跨 DocBody 计算物理页数，属性按最早的非空声明合并。元数据路径不解析页面内容。
pub fn read_ofd_properties(data: &[u8]) -> Result<(DocumentProperties, Vec<String>)> {
    let archive = Archive::open(data)?;
    let max = limit("ofd.metadata.MAX_PAGE_COUNT", 10000);
    let mut count = 0;
    let mut fields = HashMap::new();
    let mut keywords = vec![];
    let mut warnings = vec![];
    for item in archive.documents()? {
        if keywords.is_empty() {
            keywords = property_values(item.keywords.iter().map(String::as_str));
            if keywords.is_empty() {
                keywords = property_values(item.metadata.get("Keywords").map(String::as_str))
            }
        }
        let doc = archive.xml(&item.part)?;
        if let Some(pages) = doc.root_element().find("Pages") {
            count += pages
                .elements()
                .filter(|node| node.name() == "Page")
                .count();
            if count > max {
                return Err(exceeded(format!("max_page_count={max}")));
            }
        }
        for (k, v) in item.metadata {
            fields.entry(k).or_insert(v);
        }
    }
    let text = |k: &str| fields.get(k).map(String::as_str);
    let creator_application = text("Creator")
        .map(|c| text("CreatorVersion").map_or_else(|| c.to_owned(), |v| format!("{c} {v}")));
    Ok((
        DocumentProperties {
            page_count: Some(count),
            page_count_kind: Some(PageCountKind::Physical),
            title: fields.get("Title").cloned(),
            authors: property_values(text("Author")),
            subject: fields.get("Subject").cloned(),
            keywords,
            description: fields.get("Abstract").cloned(),
            identifiers: property_values(text("DocID")),
            creator_application,
            created_at: property_date(text("CreationDate").unwrap_or_default(), &mut warnings),
            modified_at: property_date(text("ModDate").unwrap_or_default(), &mut warnings),
            ..Default::default()
        },
        warnings,
    ))
}
