//! EPUB 3.3 的容器、导航和清单，正文固定为单一 spine。
use super::{assets::Registry, navigation::Item};
use crate::{
    EpubRenderOptions,
    xml::{Archive, Element, escape, normalize},
};
use chrono::{DateTime, Datelike, Utc};
use docvortex_common::unicode::is_space;
use docvortex_schema::{
    BlockType, JsonOptions, MiddleJson, Result, compact_json, inline_text, invalid,
};
use quick_xml::{Reader, Writer, events::Event};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fmt::Write;
use uuid::Uuid;

pub(super) struct Metadata {
    pub title: String,
    authors: Vec<String>,
    language: String,
    identifier: String,
    modified: DateTime<Utc>,
}
const XML: &str = "<?xml version='1.0' encoding='utf-8'?>\n";
const CONTAINER: &str = r#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="EPUB/package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#;
const CSS: &[u8] = include_bytes!("../../../../resources/epub/docvortex.css");

/// 标识计算沿用 2.0 视图，父框按主体位置还原，空的说明锚点不参与。
fn identifier(doc: &MiddleJson, title: &str, authors: &[String], lang: &str) -> Result<String> {
    let mut view = doc.to_dict(JsonOptions::FULL);
    view["schema_version"] = json!("2.0");
    for page in view["pages"].as_array_mut().unwrap() {
        for block in page["blocks"].as_array_mut().unwrap() {
            if !matches!(
                block["type"].as_str(),
                Some("image" | "table" | "chart" | "code")
            ) {
                continue;
            }
            let mut bbox = None;
            for child in block["content"].as_array_mut().unwrap() {
                let kind = child["type"].as_str().unwrap();
                if kind.ends_with("_body") {
                    bbox = Some(child["bbox"].clone())
                }
                if (kind.ends_with("caption") || kind.ends_with("footnote"))
                    && child["anchor"].is_null()
                {
                    child.as_object_mut().unwrap().shift_remove("anchor");
                }
            }
            if let Some(b) = bbox {
                block["bbox"] = b
            }
        }
    }
    let mut seed = json!({"middle_json":view,"title":title,"authors":authors,"language":lang});
    seed.sort_all_objects();
    let hash = hex::encode(Sha256::digest(compact_json(&seed)?.as_bytes()));
    Ok(Uuid::new_v5(&Uuid::NAMESPACE_URL, hash.as_bytes())
        .urn()
        .to_string())
}
/// 格式元数据仅采用明确的选项和文档主标题，应用与原版相同的 UTC 转换。
pub(super) fn metadata(doc: &MiddleJson, options: &EpubRenderOptions<'_>) -> Result<Metadata> {
    options.validate()?;
    let title = options
        .title
        .as_deref()
        .map(|s| normalize(s).trim_matches(is_space).to_owned())
        .or_else(|| {
            doc.pages
                .iter()
                .flat_map(|p| &p.blocks)
                .filter(|b| b.kind == BlockType::DocTitle)
                .map(|b| {
                    normalize(&inline_text(b.spans()))
                        .trim_matches(is_space)
                        .to_owned()
                })
                .find(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "DocVortex Document".into());
    let authors = options
        .authors
        .iter()
        .map(|s| normalize(s).trim_matches(is_space).to_owned())
        .collect::<Vec<_>>();
    let language = options.language.trim_matches(is_space).to_owned();
    let identifier = match options.identifier.as_deref() {
        Some(id) => normalize(id.trim_matches(is_space)).into_owned(),
        None => identifier(doc, &title, &authors, &language)?,
    };
    let modified = options
        .modified_at
        .map(|d| d.to_utc())
        .unwrap_or_else(|| std::time::SystemTime::now().into());
    if !(1000..=9999).contains(&modified.year()) {
        return Err(invalid("modified_at UTC year must use four digits"));
    }
    Ok(Metadata {
        title,
        authors,
        language,
        identifier,
        modified,
    })
}
/// 导航与清单只包含结构化字段，使用两空格缩进。正文混合内容不进行重排。
fn serialize(text: &str, html: bool, pretty: bool) -> Result<Vec<u8>> {
    let mut prefix = XML.as_bytes().to_vec();
    if html {
        prefix.extend_from_slice(b"<!DOCTYPE html>\n")
    }
    if !pretty {
        prefix.extend_from_slice(text.as_bytes());
        return Ok(prefix);
    }
    let mut reader = Reader::from_str(text);
    let mut writer = Writer::new_with_indent(prefix, b' ', 2);
    loop {
        let event = reader.read_event().map_err(|e| invalid(e.to_string()))?;
        if matches!(event, Event::Eof) {
            break;
        }
        writer.write_event(event)?;
    }
    let mut result = writer.into_inner();
    result.push(b'\n');
    Ok(result)
}
/// 正文和导航共同使用的 XHTML 头部及相对样式路径。
pub(super) fn xhtml(meta: &Metadata, body: Element, nav: bool) -> Result<Vec<u8>> {
    let lang = &meta.language;
    let mut root = Element::new("html")
        .attr("xmlns", "http://www.w3.org/1999/xhtml")
        .attr("xmlns:epub", "http://www.idpf.org/2007/ops")
        .attr("xml:lang", lang)
        .attr("lang", lang);
    let mut head = Element::new("head");
    head.push(Element::new("meta").attr("charset", "utf-8"));
    let mut title = Element::new("title");
    title.text(&meta.title);
    if nav {
        title.text(" — Table of Contents")
    }
    head.push(title);
    let css = if nav {
        "styles/docvortex.css"
    } else {
        "../styles/docvortex.css"
    };
    head.push(
        Element::new("link")
            .attr("rel", "stylesheet")
            .attr("href", css)
            .attr("type", "text/css"),
    );
    root.push(head);
    root.push(body);
    serialize(&root.finish(), true, nav)
}
/// 生成有序的清单和单正文 spine，只有实际写入公式时标记 mathml。
fn opf(meta: &Metadata, assets: &Registry<'_>, math: bool) -> Result<Vec<u8>> {
    let lang = &meta.language;
    let mut s = format!(
        r#"<package xmlns="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/" version="3.0" unique-identifier="pub-id" xml:lang="{lang}"><metadata><dc:identifier id="pub-id">{}</dc:identifier><dc:title>{}</dc:title><dc:language>{lang}</dc:language>"#,
        escape(&meta.identifier, false),
        escape(&meta.title, false)
    );
    for author in &meta.authors {
        write!(s, "<dc:creator>{}</dc:creator>", escape(author, false)).unwrap()
    }
    let prop = if math { r#" properties="mathml""# } else { "" };
    write!(s,r#"<meta property="dcterms:modified">{}</meta></metadata><manifest><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="content" href="text/content.xhtml" media-type="application/xhtml+xml"{prop}/><item id="style" href="styles/docvortex.css" media-type="text/css"/>"#,meta.modified.format("%Y-%m-%dT%H:%M:%SZ")).unwrap();
    for (idx, (name, (mime, _))) in assets.items.iter().enumerate() {
        write!(
            s,
            r#"<item id="asset-{}" href="assets/{name}" media-type="{mime}"/>"#,
            idx + 1
        )
        .unwrap()
    }
    s.push_str(r#"</manifest><spine><itemref idref="content"/></spine></package>"#);
    serialize(&s, false, true)
}
/// 递归建立可点击的目录层次，保留每个层级下的嵌套 list。
fn ordered(items: &[Item]) -> Element {
    let mut ol = Element::new("ol");
    for entry in items {
        let mut li = Element::new("li");
        let mut link = Element::new("a").attr("href", &entry.href);
        link.text(&entry.title);
        li.push(link);
        if !entry.children.is_empty() {
            li.push(ordered(&entry.children))
        }
        ol.push(li)
    }
    ol
}
/// 章节链接之外另建供阅读器直接跳转到正文的 landmarks 导航。
fn navigation(meta: &Metadata, items: &[Item]) -> Result<Vec<u8>> {
    let mut body = Element::new("body");
    let mut toc = Element::new("nav")
        .attr("id", "toc")
        .attr("role", "doc-toc")
        .attr("epub:type", "toc");
    toc.raw("<h1>Table of Contents</h1>");
    toc.push(ordered(items));
    body.push(toc);
    body.raw(r#"<nav id="landmarks" hidden="hidden" epub:type="landmarks"><h2>Landmarks</h2><ol><li><a href="text/content.xhtml#content-start" epub:type="bodymatter">Start of Content</a></li></ol></nav>"#);
    xhtml(meta, body, true)
}
/// 先写无压缩且无扩展字段的媒体类型，再依次写容器、清单、导航、正文与素材。
pub(super) fn package(
    meta: &Metadata,
    items: &[Item],
    content: &[u8],
    assets: &Registry<'_>,
    math: bool,
) -> Result<Vec<u8>> {
    let mut archive = Archive::new(meta.modified);
    archive.add("mimetype", "application/epub+zip", true)?;
    archive.add(
        "META-INF/container.xml",
        serialize(CONTAINER, false, true)?,
        false,
    )?;
    archive.add("EPUB/package.opf", opf(meta, assets, math)?, false)?;
    archive.add("EPUB/nav.xhtml", navigation(meta, items)?, false)?;
    archive.add("EPUB/text/content.xhtml", content, false)?;
    archive.add("EPUB/styles/docvortex.css", CSS, false)?;
    for (name, (_, bytes)) in &assets.items {
        archive.add(&format!("EPUB/assets/{name}"), bytes, false)?
    }
    archive.finish()
}
