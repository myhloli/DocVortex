//! 按强签名、包内主部件和内容判型，最后才应用无签名格式的扩展名偏好。
use crate::{
    filetypes::{IWORK, MS_OFFICE as OFFICE, WPS_FORMATS},
    iwa,
    package::{
        MAX_CONTROL_XML_BYTES, MAX_ENTRY_BYTES, PUBLICATION_ENTRY_BYTES, PUBLICATION_TOTAL_BYTES,
        Package,
    },
};
use docvortex_common::language;
use docvortex_schema::{DocumentError, Result};
use mail_parser::{Headers, MessageParser};
use quick_xml::{NsReader, events::Event, name::ResolveResult};
use roxmltree::{Document, Node};
use std::{
    collections::HashMap,
    fs::File,
    io::{Cursor, Read},
    path::Path,
};
use zune_core::bytestream::ZCursor;
use zune_jpeg::JpegDecoder;

pub const OLE_SIGNATURE: &[u8] = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1";
const RELS: &str = "_rels/.rels";
const TYPES: &str = "[Content_Types].xml";
pub const REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub const CT_NS: &str = "http://schemas.openxmlformats.org/package/2006/content-types";
pub const OFD_NS: [&str; 2] = ["http://www.ofdspec.org/2016", "http://www.ofdspec.org"];

/// 仅提取真实来源路径的最后一个后缀，绝不从解析提示推断。
pub fn source_file_suffix(path: Option<&Path>) -> Option<String> {
    crate::filetypes::path_extension(path?)
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
}
/// 严格识别带 UTF-8 BOM 或至多六十四个前导空白的 RTF 签名。
pub fn rtf_header_offset(data: &[u8]) -> Option<usize> {
    let body = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let spaces = body
        .iter()
        .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
        .count();
    if spaces > 64
        || !body
            .get(spaces..spaces + 5)?
            .eq_ignore_ascii_case(b"{\\rtf")
        || !body.get(spaces + 5)?.is_ascii_digit()
    {
        return None;
    }
    Some(data.len() - body.len() + spaces)
}

/// 与固定版 get_content_type 一致，取第一个类型字段的参数前原值，保留注释。
/// 字段切分、边界和字符集等参数的读取仍由 mail-parser 负责。
pub(super) fn media_type(headers: Headers<'_>) -> String {
    if let Some(field) = headers.all("Content-Type").next()
        && let Some(token) = field.raw_value().split(|&c| c == b';').next()
        && token.iter().filter(|&&b| b == b'/').count() == 1
    {
        return String::from_utf8_lossy(token.trim_ascii()).to_ascii_lowercase();
    }
    "text/plain".into()
}

/// 只分析有界 MIME 头，不请求外链或解码附件。
pub fn has_mhtml_header(bytes: &[u8]) -> bool {
    let prefix = &bytes[..bytes.len().min(65536)];
    if !prefix
        .windows(17)
        .any(|s| s.eq_ignore_ascii_case(b"multipart/related"))
    {
        return false;
    }
    MessageParser::new()
        .parse_headers(prefix)
        .is_some_and(|message| {
            media_type(message.headers()) == "multipart/related"
                && message
                    .headers()
                    .all("Content-Type")
                    .next()
                    .and_then(|h| h.value().as_content_type())
                    .and_then(|ct| ct.attribute("boundary"))
                    .is_some_and(|s| !s.trim_end().is_empty())
        })
}

/// WPS 扩展名只指向允许的两种底层格式，实际类型仍由容器核实。
pub fn wps_types(ext: &str) -> Option<[&'static str; 2]> {
    WPS_FORMATS.get(ext).copied()
}
/// 兼容无命名空间的控制部件，忽略外部或非主关系。
fn tag(node: Node<'_, '_>, ns: &str, name: &str) -> bool {
    node.is_element()
        && node.tag_name().name() == name
        && node.tag_name().namespace().is_none_or(|v| v == ns)
}
/// 规范关系目标中冗余的前导分隔符和反斜杠。
fn part_name(s: &str) -> String {
    s.replace('\\', "/").trim_start_matches('/').to_owned()
}
/// 从关系清单找主文档，兼容 ISO Strict 与 Transitional。
fn targets(xml: &str) -> Vec<String> {
    let Ok(doc) = Document::parse(xml) else {
        return vec![];
    };
    doc.root_element().children().filter(|n|tag(*n,REL_NS,"Relationship")&&n.attribute("TargetMode")!=Some("External")
        &&matches!(n.attribute("Type"),Some("http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"|"http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument")))
        .filter_map(|n|n.attribute("Target").map(part_name)).filter(|s|!s.is_empty()).collect()
}
/// 按 Override 的主文档类型识别，保留最后一次声明。
fn overrides(xml: &str) -> HashMap<String, String> {
    let Ok(doc) = Document::parse(xml) else {
        return HashMap::new();
    };
    doc.root_element()
        .children()
        .filter(|n| tag(*n, CT_NS, "Override"))
        .filter_map(|n| {
            let part = part_name(n.attribute("PartName")?);
            let mime = n.attribute("ContentType")?;
            (!part.is_empty() && !mime.is_empty()).then(|| (part, mime.to_owned()))
        })
        .collect()
}
/// 只读取根元素身份，正文中的注释和伪装节点不能作为格式依据。
fn main_part(package: &Package<'_>, name: &str) -> Option<&'static str> {
    let xml = package.xml(name, MAX_ENTRY_BYTES).ok()?;
    let mut reader = NsReader::from_str(&xml);
    loop {
        match reader.read_resolved_event().ok()? {
            (ResolveResult::Bound(ns), Event::Start(node) | Event::Empty(node)) => {
                return match (ns.as_ref(), node.local_name().as_ref()) {
                    (
                        "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                        | "http://purl.oclc.org/ooxml/wordprocessingml/main",
                        "document",
                    ) => Some("docx"),
                    (
                        "http://schemas.openxmlformats.org/presentationml/2006/main"
                        | "http://purl.oclc.org/ooxml/presentationml/main",
                        "presentation",
                    ) => Some("pptx"),
                    (
                        "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
                        | "http://purl.oclc.org/ooxml/spreadsheetml/main",
                        "workbook",
                    ) => Some("xlsx"),
                    _ => None,
                };
            }
            (_, Event::Eof | Event::Start(_) | Event::Empty(_)) => return None,
            _ => {}
        }
    }
}

/// 依次检查主关系声明、根元素、惯例主路径和非 OOXML 包中的 iWork 根对象。
fn office_type(package: &Package<'_>) -> Result<Option<String>> {
    if !package.is_ooxml {
        if package.contains(iwa::ROOT) {
            return Ok(iwa::read_index(package, true)?["suffix"]
                .as_str()
                .map(str::to_owned));
        }
        return Ok(None);
    }
    let rels = package
        .xml(RELS, MAX_CONTROL_XML_BYTES)
        .ok()
        .map(|s| targets(&s))
        .unwrap_or_default();
    let types = package
        .xml(TYPES, MAX_CONTROL_XML_BYTES)
        .ok()
        .map(|s| overrides(&s))
        .unwrap_or_default();
    for name in &rels {
        let Some(mime) = types.get(name) else {
            continue;
        };
        let suffix = match &**mime {
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml" => {
                "docx"
            }
            "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml" => {
                "pptx"
            }
            "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml" => "xlsx",
            _ => continue,
        };
        return Ok(Some(suffix.to_owned()));
    }
    Ok(rels
        .iter()
        .map(String::as_str)
        .chain([
            "word/document.xml",
            "ppt/presentation.xml",
            "xl/workbook.xml",
        ])
        .find_map(|name| main_part(package, name))
        .map(str::to_owned))
}

/// 只有 ODF 标准 MIME 声明才能确定 OpenDocument 类型。
fn odf_mime(value: &str) -> Option<&'static str> {
    match value.trim() {
        "application/vnd.oasis.opendocument.text" => Some("odt"),
        "application/vnd.oasis.opendocument.spreadsheet" => Some("ods"),
        "application/vnd.oasis.opendocument.presentation" => Some("odp"),
        _ => None,
    }
}
/// 首选 mimetype 成员，缺失时仅检查根目录清单的媒体类型。
fn odf_type(package: &Package<'_>) -> Option<&'static str> {
    const NS: &str = "urn:oasis:names:tc:opendocument:xmlns:manifest:1.0";
    if let Some(mime) = package.optional("mimetype", 256)
        && mime.is_ascii()
        && let Some(ext) = odf_mime(std::str::from_utf8(&mime).ok()?)
    {
        return Some(ext);
    }
    let xml = package.xml("META-INF/manifest.xml", 1024 * 1024).ok()?;
    let doc = Document::parse(&xml).ok()?;
    let root = doc.descendants().find(|n| {
        n.has_tag_name((NS, "file-entry")) && n.attribute((NS, "full-path")) == Some("/")
    })?;
    odf_mime(root.attribute((NS, "media-type"))?)
}

/// EPUB 按 OCF 标准声明或有效的容器根文件识别。
pub fn detect_epub(package: &Package<'_>) -> bool {
    const MIME: &[u8] = b"application/epub+zip";
    let container = "META-INF/container.xml";
    if package.optional("mimetype", MIME.len() as u64).as_deref() == Some(MIME) {
        return true;
    }
    if !package.contains(container) || package.validate_publication("EPUB").is_err() {
        return false;
    }
    let Ok(text) = package.xml(container, PUBLICATION_ENTRY_BYTES) else {
        return false;
    };
    let Ok(doc) = Document::parse(&text) else {
        return false;
    };
    doc.descendants().any(|n| {
        n.is_element()
            && n.tag_name().name() == "rootfile"
            && n.attribute("full-path")
                .is_some_and(|s| package.contains(s.trim_start_matches('/')))
    })
}

/// OFD 文件包含已识别命名空间及可用 DocBody 才能进入版式文档链路。
pub fn detect_ofd(package: &Package<'_>, len: usize, by_path: bool) -> bool {
    use std::sync::LazyLock;
    static VERSION: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"^1(?:\.\d+)?$").unwrap());
    if len as u64 > PUBLICATION_TOTAL_BYTES
        || !package.contains("OFD.xml")
        || (!by_path && package.validate_publication("OFD").is_err())
    {
        return false;
    }
    let Ok(text) = package.xml("OFD.xml", PUBLICATION_ENTRY_BYTES) else {
        return false;
    };
    let Ok(doc) = Document::parse(&text) else {
        return false;
    };
    let root = doc.root_element();
    let kind = root
        .attribute("DocType")
        .filter(|v| !v.is_empty())
        .unwrap_or("OFD")
        .trim();
    root.tag_name().name() == "OFD"
        && root
            .tag_name()
            .namespace()
            .is_some_and(|ns| OFD_NS.contains(&ns))
        && VERSION.is_match(root.attribute("Version").unwrap_or("").trim())
        && (kind.eq_ignore_ascii_case("ofd") || kind.eq_ignore_ascii_case("ofd-a"))
        && root
            .children()
            .any(|n| n.is_element() && n.tag_name().name() == "DocBody")
}

/// 只认 OLE 根存储中的文档流，避免把嵌套对象判成主文档。
fn ole_type(bytes: &[u8]) -> Option<&'static str> {
    if !bytes.starts_with(OLE_SIGNATURE) {
        return None;
    }
    let package = cfb::CompoundFile::open(Cursor::new(bytes)).ok()?;
    let mut names = package
        .read_root_storage()
        .filter(|entry| entry.is_stream())
        .map(|entry| entry.name().to_owned())
        .collect::<Vec<_>>();
    names.sort_unstable();
    names.iter().find_map(|s| match &**s {
        "WordDocument" => Some("doc"),
        "Book" | "Workbook" => Some("xls"),
        "PowerPoint Document" => Some("ppt"),
        _ => None,
    })
}
/// 扩展名仅在模型返回未知、容器确有完整控制结构时补全。
fn valid_office_container(data: &[u8], package: Option<&Package<'_>>, ext: &str) -> Result<bool> {
    if matches!(ext, "docx" | "pptx" | "xlsx") {
        let Some(p) = package else {
            return Ok(false);
        };
        if !p.is_ooxml {
            p.validate_ooxml()?;
        }
        let root = |name: &str, ns: &str, expected: &str| {
            p.xml(name, MAX_CONTROL_XML_BYTES).is_ok_and(|t| {
                Document::parse(&t).is_ok_and(|doc| tag(doc.root_element(), ns, expected))
            })
        };
        Ok(root(TYPES, CT_NS, "Types") && root(RELS, REL_NS, "Relationships"))
    } else {
        Ok(data.starts_with(OLE_SIGNATURE)
            && cfb::CompoundFile::open(Cursor::new(data))
                .is_ok_and(|p| p.walk().any(|e| e.is_stream())))
    }
}
/// 只有通过容器检查且属于对应产品家族的 WPS 输入才会被接受。
pub fn guess_wps_suffix(bytes: &[u8], extension: &str) -> Result<String> {
    wps(bytes, extension, None)
}

/// 强制 WPS 家族仍按文件头确认 ZIP 或 OLE 类型，再从实际来源获取包结构。
fn wps(bytes: &[u8], extension: &str, file: Option<File>) -> Result<String> {
    let types = wps_types(extension).ok_or_else(|| {
        DocumentError::request(
            "file_type_unsupported",
            format!("Unsupported native input format: {extension}"),
            Some("file_suffix"),
        )
    })?;
    let suffix = if bytes.starts_with(OLE_SIGNATURE) {
        ole_type(bytes).map(str::to_owned)
    } else if bytes.starts_with(b"PK\x03\x04") {
        probe(bytes, file)?
            .as_ref()
            .map(office_type)
            .transpose()?
            .flatten()
    } else {
        None
    };
    Ok(suffix
        .filter(|v| types.contains(&v.as_str()))
        .unwrap_or_else(|| "unknown".into()))
}

/// 强格式不因 CSV、HTML 或 TeX 后缀改变，iWork 和 ODF 等仅由包身份决定。
fn strong(s: &str) -> bool {
    OFFICE.contains(&s)
        || IWORK.contains(&s)
        || matches!(
            s,
            "pdf"
                | "rtf"
                | "epub"
                | "mhtml"
                | "ofd"
                | "odt"
                | "ods"
                | "odp"
                | "png"
                | "jpg"
                | "jpeg"
                | "webp"
                | "gif"
                | "bmp"
                | "tif"
                | "tiff"
                | "jp2"
        )
}
/// 统一以文件名提示处理无签名文本和同族 Office 类型。
fn resolve<'a>(mut label: &'a str, header: &[u8], ext: &'a str) -> &'a str {
    if OFFICE.contains(&label) && OFFICE.contains(&ext) {
        label = ext;
    }
    if IWORK.contains(&label) || matches!(label, "odt" | "ods" | "odp" | "epub" | "ofd") {
        label = "unknown";
    }
    if matches!(ext, "csv" | "tsv") {
        if !strong(label) {
            label = ext;
        }
    } else if matches!(label, "csv" | "tsv") {
        label = if matches!(ext, "" | "odt" | "ods" | "odp") {
            "txt"
        } else {
            ext
        };
    }
    if IWORK.contains(&label) {
        return "unknown";
    }
    if matches!(ext, "html" | "htm" | "shtml") && !strong(label) {
        label = "html";
    }
    if !strong(label) && (matches!(ext, "tex" | "latex") || matches!(label, "tex" | "latex")) {
        if header.is_empty()
            || header.contains(&0)
            || header.starts_with(b"PK\x03\x04")
            || header.starts_with(OLE_SIGNATURE)
        {
            return "unknown";
        }
        if matches!(ext, "tex" | "latex")
            || ext.is_empty()
                && [br"\documentclass".as_slice(), br"\begin{document}"]
                    .iter()
                    .any(|m| header.windows(m.len()).any(|s| s == *m))
        {
            return "tex";
        }
        return "txt";
    }
    label
}

/// 依据输入来源选择内存切片或受限文件读取器，两者使用同一套包预算。
fn probe(bytes: &[u8], file: Option<File>) -> Result<Option<Package<'_>>> {
    match file {
        Some(f) => Package::probe_file(f),
        None => Package::probe(bytes),
    }
}
/// 保留路径与字节两种分类先后顺序，模型只在确定性判型耗尽后启动。
fn detect(
    bytes: &[u8],
    path: Option<&Path>,
    file: Option<File>,
    identify: impl FnOnce() -> Result<&'static str>,
) -> Result<String> {
    let by_path = file.is_some();
    let extension = source_file_suffix(path).unwrap_or_default();
    let ext = &*extension;
    if wps_types(ext).is_some() {
        return wps(bytes, ext, file);
    }
    let header = &bytes[..bytes.len().min(65536)];
    if !by_path && header.starts_with(b"%PDF") {
        return Ok("pdf".into());
    }
    if rtf_header_offset(header).is_some() {
        return Ok("rtf".into());
    }
    if !by_path && has_mhtml_header(header) {
        return Ok("mhtml".into());
    }
    let len = match &file {
        Some(f) => usize::try_from(f.metadata()?.len()).unwrap_or(usize::MAX),
        None => bytes.len(),
    };
    let package = probe(bytes, file)?;
    if let Some(p) = package.as_ref() {
        let office = office_type(p)?;
        if detect_ofd(p, len, by_path) {
            return Ok("ofd".into());
        }
        if detect_epub(p) {
            return Ok("epub".into());
        }
        if let Some(s) = office {
            return Ok(s);
        }
        if let Some(s) = odf_type(p) {
            return Ok(s.into());
        }
    }
    if let Some(s) = ole_type(bytes) {
        return Ok(s.into());
    }
    if by_path {
        if header.starts_with(b"%PDF") {
            return Ok("pdf".into());
        }
        if has_mhtml_header(header) {
            return Ok("mhtml".into());
        }
    }
    let detected = identify()?;
    if detected == "unknown"
        && header.starts_with(b"\xff\xd8\xff")
        && JpegDecoder::new(ZCursor::new(header))
            .decode_headers()
            .is_ok()
    {
        return Ok("jpeg".into());
    }
    let suffix = resolve(detected, header, ext);
    if suffix == "unknown"
        && OFFICE.contains(&ext)
        && valid_office_container(bytes, package.as_ref(), ext)?
    {
        return Ok(extension);
    }
    Ok(suffix.into())
}

/// 从内存内容和可选文件名识别真实格式，未经验证的分隔符文本返回 txt。
pub fn guess_suffix_by_bytes(data: &[u8], filename: Option<&Path>) -> Result<String> {
    detect(data, filename, None, || {
        language::identify_bytes(data)
            .map_err(|e| DocumentError::new("detection_failed", e.to_string(), None))
    })
}

/// 文件只读探测，非包、非 OLE 数据仅需读取有限首尾，模型自行按路径抽样。
pub fn guess_suffix_by_path(path: impl AsRef<Path>) -> Result<String> {
    let path = path.as_ref();
    detect_path(path, || {
        language::identify_path(path)
            .map_err(|e| DocumentError::new("detection_failed", e.to_string(), None))
    })
}

/// 只读取固定上限的文件头。OLE 需要连续内存时复用前缀，ZIP 使用文件本身读取目录。
fn detect_path(path: &Path, identify: impl FnOnce() -> Result<&'static str>) -> Result<String> {
    let mut file = File::open(path)?;
    let mut prefix = Vec::with_capacity(65536);
    (&mut file).take(65536).read_to_end(&mut prefix)?;
    if prefix.starts_with(OLE_SIGNATURE) {
        file.read_to_end(&mut prefix)?;
    }
    detect(&prefix, Some(path), Some(file), identify)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use sha2::{Digest, Sha256};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    #[ignore = "需要 dev/detection_cases.py 固化的原版调用"]
    /// 逐项重放路径和字节输入。原版单测模拟弱置信度时，仅替换最后的分类函数。
    fn observed_detection() {
        let root = Path::new("../../output/detection/observed");
        let data: Vec<Value> =
            serde_json::from_slice(&fs::read(root.join("index.json")).unwrap()).unwrap();
        let mut differences = Vec::new();
        for (i, row) in data.iter().enumerate() {
            let dir = tempdir().unwrap();
            let name = row["name"].as_str().map(|name| dir.path().join(name));
            if let Some(errno) = row["error"].as_i64() {
                let p = if errno == 21 {
                    dir.path()
                } else {
                    name.as_deref().unwrap()
                };
                let error = guess_suffix_by_path(p).unwrap_err();
                assert_eq!(error.code, "io_error");
                assert_eq!(
                    error.message,
                    std::io::Error::from_raw_os_error(errno as i32).to_string()
                );
                continue;
            }
            let key = row["key"].as_str().unwrap();
            let bytes = fs::read(root.join(key)).unwrap();
            assert_eq!(hex::encode(Sha256::digest(&bytes)), key);
            let unknown = row["unknown"].as_bool().unwrap();
            let actual = if row["by_path"] == true {
                let p = name.as_deref().unwrap();
                fs::write(p, &bytes).unwrap();
                if unknown {
                    detect_path(p, || Ok("unknown"))
                } else {
                    guess_suffix_by_path(p)
                }
            } else if unknown {
                detect(&bytes, name.as_deref(), None, || Ok("unknown"))
            } else {
                guess_suffix_by_bytes(&bytes, name.as_deref())
            };
            let got = match actual {
                Ok(label) => json!(label),
                Err(e) => json!(e),
            };
            if got != row["expected"] {
                differences
                    .push(json!({"i":i,"got":got,"expected":row["expected"],"test":row["suite"]}));
            }
        }
        fs::write(
            root.join("report.json"),
            serde_json::to_vec_pretty(&json!({"count":data.len(),"differences":differences}))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(data.len(), 198);
        assert!(differences.is_empty(), "{differences:?}");
    }
}
