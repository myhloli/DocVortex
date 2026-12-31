//! OPF 只读取 Dublin Core 标准命名空间，保留多值顺序与日期诊断。
use super::*;
use docvortex_common::properties::{property_date, property_text};
use docvortex_schema::PageCountKind;
use roxmltree::Node;
const DC: &str = "http://purl.org/dc/elements/1.1/";
const OPF: &str = "http://www.idpf.org/2007/opf";

/// 从整个属性元素取文本文字，忽略非正文注释。
fn value(n: Node<'_, '_>) -> Option<String> {
    property_text(
        &n.descendants()
            .filter(|c| c.is_text())
            .filter_map(|c| c.text())
            .collect::<String>(),
    )
}
/// 首个非空单值生效，专门的修改与创建时间可覆盖事件日期。
pub(super) fn read(
    root: Node<'_, '_>,
    spine: usize,
    warnings: &mut Vec<String>,
) -> DocumentProperties {
    let mut p = DocumentProperties {
        page_count: Some(spine),
        page_count_kind: Some(PageCountKind::Spine),
        ..Default::default()
    };
    for n in root.descendants().filter(|n| n.is_element()) {
        let tag = n.tag_name();
        if tag.name() == "meta" {
            let k = n
                .attribute("property")
                .filter(|s| !s.is_empty())
                .or_else(|| n.attribute("name"))
                .unwrap_or("")
                .to_lowercase();
            let Some(v) = n
                .attribute("content")
                .and_then(property_text)
                .or_else(|| value(n))
            else {
                continue;
            };
            match k.as_str() {
                "keywords" | "keyword" => p.keywords.push(v),
                "dcterms:modified" => p.modified_at = property_date(&v, warnings).or(p.modified_at),
                "dcterms:created" => p.created_at = property_date(&v, warnings).or(p.created_at),
                "generator" if p.creator_application.is_none() => p.creator_application = Some(v),
                _ => {}
            }
        } else if tag.namespace() == Some(DC)
            && let Some(v) = value(n)
        {
            match tag.name() {
                "title" if p.title.is_none() => p.title = Some(v),
                "description" if p.description.is_none() => p.description = Some(v),
                "publisher" if p.publisher.is_none() => p.publisher = Some(v),
                "creator" => p.authors.push(v),
                "language" => p.languages.push(v),
                "identifier" => p.identifiers.push(v),
                "subject" => {
                    p.subject.get_or_insert_with(|| v.clone());
                    p.keywords.push(v);
                }
                "date" => match n.attribute((OPF, "event")) {
                    Some("creation") if p.created_at.is_none() => {
                        p.created_at = property_date(&v, warnings)
                    }
                    Some("modification") if p.modified_at.is_none() => {
                        p.modified_at = property_date(&v, warnings)
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }
    p
}
