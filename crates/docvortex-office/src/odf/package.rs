//! ODF 部件访问。压缩包、XML 与媒体分别计费，同一资源的多次引用只计一次。
use super::*;
use docvortex_common::{assets::xml_text, unicode::repr};
use docvortex_formats::package::{
    PUBLICATION_ENTRIES as COUNT, PUBLICATION_ENTRY_BYTES as ENTRY,
    PUBLICATION_TOTAL_BYTES as TOTAL,
};
use quick_xml::{Reader, events::Event};
const MANIFEST_PATH: &str = "META-INF/manifest.xml";
/// 构造保留旧版错误类型的格式错误。
pub fn malformed(msg: impl AsRef<str>) -> DocumentError {
    DocumentError::format(
        Exception::OdfParseError,
        format!("Malformed ODF package: {}", msg.as_ref()),
    )
}
/// 明确标记资源拒绝，不在可选部件分支静默降级。
pub fn over(msg: impl AsRef<str>) -> DocumentError {
    DocumentError::format(
        Exception::OdfResourceLimitError,
        format!("ODF resource limit exceeded: {}", msg.as_ref()),
    )
}
/// 类型与主故事的名称按标准一一对应。
fn identity(ext: FileSuffix) -> (&'static str, &'static str) {
    match ext {
        FileSuffix::Odt => ("application/vnd.oasis.opendocument.text", "text"),
        FileSuffix::Ods => (
            "application/vnd.oasis.opendocument.spreadsheet",
            "spreadsheet",
        ),
        FileSuffix::Odp => (
            "application/vnd.oasis.opendocument.presentation",
            "presentation",
        ),
        _ => ("", ""),
    }
}
pub struct Archive<'d> {
    pkg: Package<'d>,
    pub types: HashMap<String, String>,
    assets: HashMap<String, Arc<[u8]>>,
    bytes: usize,
}
/// 打开真正的 XML 部件前检查 DTD 和文档大小，用事件边界避免对注释或 CDATA 误报。
fn bounds(data: &str, path: &str) -> Result<()> {
    let mut reader = Reader::from_str(data);
    let mut count = 0;
    let mut depth = 0usize;
    loop {
        match reader.read_event() {
            Ok(Event::DocType(_)) => {
                return Err(malformed(format!("DTD is not allowed in {}", repr(path))));
            }
            Ok(e @ (Event::Start(_) | Event::Empty(_))) => {
                count += 1;
                if count > 2_000_000 {
                    return Err(over(format!(
                        "{} exceeds max_xml_nodes=2000000",
                        repr(path)
                    )));
                }
                if depth >= 256 {
                    return Err(over(format!("{} exceeds max_xml_depth=256", repr(path))));
                }
                if matches!(e, Event::Start(_)) {
                    depth += 1
                }
            }
            Ok(Event::End(_)) => depth = depth.saturating_sub(1),
            Ok(Event::Eof) | Err(_) => break,
            _ => (),
        }
    }
    Ok(())
}
/// 区分缺失、损坏与超过预算。可选部件只容忍普通解析失败。
pub fn parse<'a>(
    source: Option<&'a str>,
    name: &str,
    required: bool,
) -> Result<Option<Document<'a>>> {
    let Some(data) = source else { return Ok(None) };
    bounds(data, name)?;
    let opts = roxmltree::ParsingOptions {
        nodes_limit: 8_000_001,
        ..Default::default()
    };
    match Document::parse_with_options(data, opts) {
        Ok(doc) => Ok(Some(doc)),
        Err(roxmltree::Error::NodesLimitReached) => Err(over(format!(
            "{} exceeds max_xml_nodes=2000000",
            repr(name)
        ))),
        Err(e) if required => Err(malformed(format!(
            "invalid XML part {}: {}",
            repr(name),
            crate::metadata::diagnosis(data, e)
        ))),
        Err(_) => Ok(None),
    }
}
impl<'d> Archive<'d> {
    /// 在读取正文前验证容器、主类型和加密声明。XML 可选成员按实际使用情况解压。
    fn open(data: &'d [u8], ext: FileSuffix) -> Result<Self> {
        let pkg = Package::open(data).map_err(|e| malformed(e.to_string()))?;
        if pkg.count > COUNT {
            return Err(over(format!("max_entry_count={COUNT}")));
        }
        if let Some(n) = &pkg.duplicate {
            return Err(malformed(format!("duplicate member {}", repr(n))));
        }
        let mut total = 0;
        for (n, m) in &pkg.entries {
            if n.contains(['\0', '\\'])
                || n.starts_with('/')
                || n.split('/').any(|v| v == "..")
                || n.split('/').all(|s| matches!(s, "" | "."))
            {
                return Err(malformed(format!("unsafe member path {}", repr(n))));
            }
            if m.size > ENTRY {
                return Err(over(format!(
                    "member {} exceeds max_entry_bytes={ENTRY}",
                    repr(n)
                )));
            }
            total += m.size;
            if total > TOTAL {
                return Err(over(format!("max_total_bytes={TOTAL}")));
            }
        }
        let mut this = Self {
            pkg,
            types: HashMap::new(),
            assets: HashMap::new(),
            bytes: 0,
        };
        let mut encrypted = false;
        let expected = identity(ext).0;
        let mime = this
            .pkg
            .optional("mimetype", ENTRY)
            .filter(|d| d.is_ascii())
            .and_then(|d| String::from_utf8(d).ok());
        let types = [FileSuffix::Odt, FileSuffix::Ods, FileSuffix::Odp].map(|s| identity(s).0);
        let mut actual = mime.as_deref().map(str::trim).filter(|s| types.contains(s));
        if actual.is_none_or(|s| s == expected) {
            let src = this.source(MANIFEST_PATH, false)?;
            if let Some(doc) = parse(src.as_deref(), MANIFEST_PATH, false)? {
                for el in doc.descendants() {
                    match el.tag() {
                        (MANIFEST, "encryption-data") => encrypted = true,
                        (MANIFEST, "file-entry") => {
                            let path = el.attr(MANIFEST, "full-path");
                            let mime = el.attr(MANIFEST, "media-type");
                            if !path.is_empty() && !mime.is_empty() {
                                this.types.insert(path.into(), mime.into());
                            }
                        }
                        _ => (),
                    }
                }
            }
            if actual.is_none() {
                actual = this
                    .types
                    .get("/")
                    .map(String::as_str)
                    .filter(|s| types.contains(s))
            }
        }
        if let Some(found) = actual
            && found != expected
        {
            return Err(malformed(format!("expected '{expected}', got '{found}'")));
        }
        if encrypted {
            return Err(DocumentError::format(
                Exception::OdfEncryptedError,
                "Encrypted ODF documents are not supported",
            ));
        }
        Ok(this)
    }
    /// 必需 XML 打开失败直接报错，选读的样式文件缺失时继续使用正文内样式。
    pub fn source(&self, name: &str, required: bool) -> Result<Option<String>> {
        if !self.pkg.contains(name) {
            if required {
                return Err(malformed(format!("missing required part {}", repr(name))));
            }
            return Ok(None);
        }
        let bytes = match self.pkg.read(name, ENTRY) {
            Ok(d) => d,
            Err(e) if required => {
                return Err(malformed(format!("cannot read {}: {e}", repr(name))));
            }
            _ => return Ok(None),
        };
        match xml_text(&bytes) {
            Ok(s) => Ok(Some(s.into_owned())),
            Err(e) if required => Err(malformed(format!("invalid XML part {}: {e}", repr(name)))),
            _ => Ok(None),
        }
    }
    /// 可选元数据若存在则要求完整，对外由元数据读取器转换成告警。
    pub fn meta(&self) -> Result<Option<String>> {
        self.source("meta.xml", self.pkg.contains("meta.xml"))
    }
    /// 同名图片跨正文、表格和页眉复用，只在首次读取时占用预算。
    pub fn asset(&mut self, name: &str) -> Result<Option<Arc<[u8]>>> {
        if let Some(d) = self.assets.get(name) {
            return Ok(Some(d.clone()));
        }
        let Some(data) = self.pkg.optional(name, ENTRY) else {
            return Ok(None);
        };
        self.bytes += data.len();
        if self.bytes > ENTRY as usize {
            return Err(over(format!("max_asset_total_bytes={ENTRY}")));
        }
        let data: Arc<[u8]> = data.into();
        self.assets.insert(name.into(), data.clone());
        Ok(Some(data))
    }
}
/// 所有引用先百分号解码，然后相对当前 XML 部件解析。排除外链、协议与根目录跳转。
pub fn resolve(href: &str, base: &str, object: bool) -> Option<String> {
    let raw = percent_encoding::percent_decode_str(href.trim()).decode_utf8_lossy();
    let path = raw.split(['#', '?']).next()?.replace('\\', "/");
    if path.is_empty() || path.starts_with('/') || path.split('/').next()?.contains(':') {
        return None;
    }
    let mut item = crate::opc::resolve(base, &path)?;
    if object && !item.ends_with(".xml") {
        item.push_str("/content.xml")
    }
    Some(item)
}
/// 在同一借用范围中装载主故事和样式，元数据与正文使用相同的可见性规则。
pub fn with_document<T>(
    data: &[u8],
    ext: FileSuffix,
    visit: impl for<'a, 'i> FnOnce(&mut Archive<'_>, Styles<'a, 'i>, Node<'a, 'i>) -> Result<T>,
) -> Result<T> {
    let mut pkg = Archive::open(data, ext)?;
    let content = pkg.source("content.xml", true)?;
    let doc = parse(content.as_deref(), "content.xml", true)?.unwrap();
    let root = doc.root_element();
    let local = identity(ext).1;
    let body = root
        .find(OFFICE, "body")
        .and_then(|n| n.child(OFFICE, local))
        .ok_or_else(|| malformed(format!("content.xml has no office:{local} body")))?;
    let source = pkg.source("styles.xml", false)?;
    let doc_styles = parse(source.as_deref(), "styles.xml", false)?;
    let styles = Styles::new(doc_styles.as_ref().map(Document::root_element), root);
    visit(&mut pkg, styles, body)
}
