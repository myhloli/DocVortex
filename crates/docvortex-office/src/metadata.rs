//! 属性只打开声明、关系、元数据和可数页的索引，不要求正文可解析。
use super::*;
use docvortex_common::properties::{property_count, property_date, property_text, property_values};
use docvortex_formats::package::MAX_ENTRY_BYTES;
use opc::*;
use quick_xml::{Reader, events::Event};
use roxmltree::Node;

const DC: &str = "http://purl.org/dc/elements/1.1/";
const DCT: &str = "http://purl.org/dc/terms/";
const CP: &str = "http://schemas.openxmlformats.org/package/2006/metadata/core-properties";
const APP: &str = "http://schemas.openxmlformats.org/officeDocument/2006/extended-properties";
/// 返回第一个非空字段，不能把同名的不同命名空间元素合并。
fn value(root: Node<'_, '_>, ns: &str, key: &str) -> Option<String> {
    root.descendants()
        .filter(|n| n.has_tag_name((ns, key)))
        .find_map(|n| property_text(&text(n)))
}
/// 使用 XML 事件栈定位未闭合的元素，在损坏的元数据警告中保留原有行列号。
pub(crate) fn diagnosis(data: &str, e: roxmltree::Error) -> String {
    if data.is_empty() {
        return "Document is empty, line 1, column 1 (<string>, line 1)".into();
    }
    if !data.trim_start().starts_with('<') {
        let s = data.trim_start();
        let (row, col) = position(&data[..data.len() - s.len()]);
        return format!(
            "Start tag expected, '<' not found, line {row}, column {col} (<string>, line {row})"
        );
    }
    if matches!(
        e,
        roxmltree::Error::UnclosedRootNode | roxmltree::Error::UnexpectedEndOfStream
    ) {
        let mut r = Reader::from_str(data);
        let mut stack = vec![];
        loop {
            let off = r.buffer_position() as usize;
            match r.read_event() {
                Ok(Event::Start(n)) => stack.push((n.name().as_ref().to_owned(), off)),
                Ok(Event::End(_)) => {
                    stack.pop();
                }
                Ok(Event::Eof) | Err(_) => break,
                _ => (),
            }
        }
        if let Some((bytes, at)) = stack.last() {
            let name = bytes;
            let (row, col) = position(data);
            let (line, _) = position(&data[..*at]);
            return format!(
                "Premature end of data in tag {name} line {line}, line {row}, column {col} (<string>, line {row})"
            );
        }
    }
    e.to_string()
}
/// XML 诊断按 Unicode 字符从一开始计算列号。
fn position(text: &str) -> (usize, usize) {
    (
        text.bytes().filter(|v| *v == b'\n').count() + 1,
        text.rsplit('\n').next().unwrap_or_default().chars().count() + 1,
    )
}
/// 元数据部件单独检查长度。可选部件缺失时保持默认属性。
fn xml<T>(
    pkg: &Package<'_>,
    name: &str,
    visit: impl FnOnce(Node<'_, '_>) -> Result<T>,
) -> Result<Option<T>> {
    let Some(entry) = pkg.entries.get(name) else {
        return Ok(None);
    };
    if entry.size > MAX_ENTRY_BYTES {
        return Err(DocumentError::new(
            "resource_limit",
            format!("Metadata part too large: {name}"),
            None,
        ));
    }
    let data = pkg.xml(name, MAX_ENTRY_BYTES)?;
    let doc = roxmltree::Document::parse_with_options(
        &data,
        roxmltree::ParsingOptions {
            nodes_limit: 16_000_000,
            ..Default::default()
        },
    )
    .map_err(|e| invalid(diagnosis(&data, e)))?;
    visit(doc.root_element()).map(Some)
}
/// 按包级关系读取属性。自定义部件、Strict 命名空间和隐藏页参与对应版本的总数。
pub fn read_ooxml_properties(
    data: &[u8],
    suffix: FileSuffix,
) -> Result<(DocumentProperties, Vec<String>)> {
    read_package(Package::open(data), suffix)
}
/// 打开已由宿主检查的文件，保留对媒体的预算扫描，只展开属性和目录所需部件。
pub fn read_ooxml_file_properties(
    file: std::fs::File,
    suffix: FileSuffix,
) -> Result<(DocumentProperties, Vec<String>)> {
    read_package(Package::open_ooxml_file(file), suffix)
}
/// 不同来源共用所有 XML 解析、关系目标、页数与告警行为。
fn read_package(
    package: Result<Package<'_>>,
    suffix: FileSuffix,
) -> Result<(DocumentProperties, Vec<String>)> {
    let pkg = package.map_err(|e| {
        if e.message == "File is not a zip file" {
            invalid(e.message)
        } else {
            e
        }
    })?;
    if pkg.duplicate.is_some() {
        return Err(failed("Duplicate OOXML package members"));
    }
    if xml(&pkg, TYPES, |_| Ok(()))?.is_none() {
        return Err(failed("Missing OOXML content types"));
    }
    let mut main = default_part(suffix)?.to_owned();
    let mut core = "docProps/core.xml".to_owned();
    let mut app = "docProps/app.xml".to_owned();
    xml(&pkg, ROOT_RELS, |root| {
        for rel in root.children().filter(Node::is_element) {
            if rel.attribute("TargetMode") == Some("External") {
                continue;
            }
            let raw = rel.attribute("Target").unwrap_or("");
            let path = normalized(raw)
                .filter(|s| !s.contains('\\'))
                .ok_or_else(|| failed("Invalid OOXML relationship target"))?;
            let path = if path.is_empty() {
                ".".to_owned()
            } else {
                path
            };
            match rel.attribute("Type").unwrap_or("").rsplit('/').next() {
                Some("officeDocument") => main = path,
                Some("core-properties") => core = path,
                Some("extended-properties") => app = path,
                _ => {}
            }
        }
        Ok(())
    })?;
    if !pkg.contains(&main) {
        return Err(failed(format!("Missing OOXML document part: {main}")));
    }
    let mut props = DocumentProperties::default();
    let mut warnings = vec![];
    for (is_core, path) in [(true, core), (false, app)] {
        let result = xml(&pkg, &path, |root| {
            let field = |ns, key| value(root, ns, key);
            let list = |ns, key| property_values(field(ns, key).as_deref());
            if is_core {
                props.title = field(DC, "title");
                props.authors = list(DC, "creator");
                props.subject = field(DC, "subject");
                props.description = field(DC, "description");
                props.keywords = list(CP, "keywords");
                props.languages = list(DC, "language");
                props.identifiers = list(DC, "identifier");
                props.created_at =
                    field(DCT, "created").and_then(|v| property_date(&v, &mut warnings));
                props.modified_at =
                    field(DCT, "modified").and_then(|v| property_date(&v, &mut warnings));
            } else {
                props.creator_application = field(APP, "Application");
                if suffix == FileSuffix::Docx {
                    props.page_count = field(APP, "Pages").and_then(|v| property_count(&v));
                    props.page_count_kind = props.page_count.map(|_| PageCountKind::Declared);
                }
            }
            Ok(())
        });
        if let Err(e) = result {
            if e.code == "resource_limit" {
                return Err(e);
            }
            warnings.push(format!("OOXML {path}: {e}"))
        }
    }
    if suffix != FileSuffix::Docx {
        let (ns, tag, kind) = if suffix == FileSuffix::Pptx {
            ("presentationml", "sldId", PageCountKind::Slide)
        } else {
            ("spreadsheetml", "sheet", PageCountKind::Sheet)
        };
        let normal = format!("http://schemas.openxmlformats.org/{ns}/2006/main");
        let strict = format!("http://purl.oclc.org/ooxml/{ns}/main");
        props.page_count = xml(&pkg, &main, |root| {
            Ok(root
                .descendants()
                .filter(|n| {
                    n.has_tag_name((normal.as_str(), tag)) || n.has_tag_name((strict.as_str(), tag))
                })
                .count())
        })?;
        props.page_count_kind = Some(kind);
    }
    Ok((props, warnings))
}

use crate::binary::{Bytes, decode, utf16le};
use crate::ole::Ole;
use chrono::{DateTime, Datelike, SecondsFormat};

/// 只读取 OLE Property Set 的第一个标准节，不展开自定义属性字典和可能很大的缩略图。
fn section(data: &[u8]) -> std::collections::BTreeMap<u32, &[u8]> {
    let mut result = std::collections::BTreeMap::new();
    let Some(body) = data.le32(44).and_then(|at| data.get(at as usize..)) else {
        return result;
    };
    let count = body.le32(4).unwrap_or_default() as usize;
    for pair in body
        .get(8..)
        .unwrap_or_default()
        .as_chunks::<8>()
        .0
        .iter()
        .take(count)
    {
        let id = pair.le32(0).unwrap();
        if id > 28 {
            continue;
        }
        let offset = pair.le32(4).unwrap() as usize;
        if let Some(value) = body.get(offset..) {
            result.insert(id, value);
        }
    }
    result
}
/// 只接受属性集中声明的整型代码页和页数。
fn integer(raw: Option<&&[u8]>) -> Option<usize> {
    let bytes = *raw?;
    match bytes.le32(0)? {
        2 => usize::try_from(bytes.i16_le(4)?).ok(),
        18 => Some(bytes.le16(4)? as usize),
        3 | 19 | 22 | 23 => Some(bytes.le32(4)? as usize),
        _ => None,
    }
}
/// 按 ANSI 或宽字符属性保存终止符语义。长度受所在流实际大小限制。
fn ole_text(raw: Option<&&[u8]>, code: u16) -> Option<String> {
    let data = *raw?;
    let n = data.le32(4)? as usize;
    let rest = data.get(8..)?;
    match data.le32(0)? {
        8 | 30 => {
            let bytes = &rest[..rest.len().min(n.saturating_sub(1))];
            if bytes.contains(&0) {
                property_text(&decode(
                    &bytes
                        .iter()
                        .copied()
                        .filter(|&v| v != 0)
                        .collect::<Vec<_>>(),
                    code,
                ))
            } else {
                property_text(&decode(bytes, code))
            }
        }
        31 => {
            let text = utf16le(&rest[..rest.len().min(n.saturating_mul(2))]);
            property_text(text.split('\0').next()?)
        }
        _ => None,
    }
}
/// FILETIME 从 1601 年起按一百纳秒计数，协议端保留到微秒并显式记录 UTC。
fn ole_date(raw: Option<&&[u8]>) -> Option<String> {
    let bytes = *raw?;
    if bytes.le32(0)? != 64 {
        return None;
    }
    let dt =
        DateTime::from_timestamp_micros((bytes.le64(4)? / 10) as i64 - 11_644_473_600_000_000)?;
    if dt.year() > 9999 {
        return None;
    }
    let precision = if dt.timestamp_subsec_micros() == 0 {
        SecondsFormat::Secs
    } else {
        SecondsFormat::Micros
    };
    Some(dt.to_rfc3339_opts(precision, false))
}
/// Word、PowerPoint、Excel 二进制文档共享元数据读取，演示文稿使用独立的幻灯片计数。
pub fn read_ole_properties(
    data: &[u8],
    suffix: FileSuffix,
) -> Result<(DocumentProperties, Vec<String>)> {
    let mut ole = Ole::open(data)?;
    let main = ole.optional("\u{5}SummaryInformation")?;
    let summary = ole.optional("\u{5}DocumentSummaryInformation");
    read_ole_property_streams(suffix, &main, summary)
}
/// 已读出的主属性在可选扩展流读取失败时仍然有效，资源预算错误必须直接传播。
pub fn read_ole_property_streams(
    suffix: FileSuffix,
    main: &[u8],
    summary: Result<Vec<u8>>,
) -> Result<(DocumentProperties, Vec<String>)> {
    let (summary, diagnostics) = match summary {
        Ok(value) => (value, vec![]),
        Err(e) if e.code == "resource_limit" => return Err(e),
        Err(e) => (vec![], vec![format!("OLE property streams: {e}")]),
    };
    let m = section(main);
    let s = section(&summary);
    let encoding = |v| {
        integer(v)
            .and_then(|n| u16::try_from(n).ok())
            .filter(|&v| v > 0)
    };
    let code = encoding(m.get(&1)).unwrap_or(1252);
    let doc_code = encoding(s.get(&1)).unwrap_or(code);
    let val = |n| ole_text(m.get(&n), code);
    let count = integer(if suffix == FileSuffix::Ppt {
        s.get(&7)
    } else {
        m.get(&14)
    });
    Ok((
        DocumentProperties {
            title: val(2),
            subject: val(3),
            authors: property_values(val(4).as_deref()),
            keywords: property_values(val(5).as_deref()),
            description: val(6),
            creator_application: val(18),
            languages: property_values(ole_text(s.get(&27), doc_code).as_deref()),
            created_at: ole_date(m.get(&12)),
            modified_at: ole_date(m.get(&13)),
            page_count: count,
            page_count_kind: count.map(|_| PageCountKind::Declared),
            ..Default::default()
        },
        diagnostics,
    ))
}
