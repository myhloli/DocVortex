//! OCF 资源寻址、声明读取与无环回退。
use super::*;
use crate::{
    html::resources::decode,
    package::{PUBLICATION_ENTRIES, PUBLICATION_ENTRY_BYTES, PUBLICATION_TOTAL_BYTES, Package},
};
use docvortex_common::assets::xml_text;
use docvortex_schema::ErrorKind;
use roxmltree::Node;
const ENCRYPTION: &str = "META-INF/encryption.xml";
pub(super) const SVG: &str = "image/svg+xml";
pub(super) struct Book<'a> {
    package: Package<'a>,
    cache: HashMap<String, Arc<[u8]>>,
    encrypted: HashSet<String>,
    assets: HashSet<String>,
    asset_bytes: usize,
    types: HashMap<String, String>,
    pub spine: Vec<Option<(String, bool)>>,
    pub properties: DocumentProperties,
    pub warnings: Vec<String>,
}
pub(super) type Target = (String, Option<String>);
/// 只按字面斜线拆分 URI，编码后出现分隔符或回跳的路径不允许进入索引。
fn resolve(href: &str, base: &str) -> Option<Target> {
    let raw = href.trim();
    if raw.is_empty() || raw.starts_with("//") || url::Url::parse(raw).is_ok() {
        return None;
    }
    let (before, fragment) = raw.split_once('#').map_or((raw, None), |(s, f)| {
        (s, (!f.is_empty()).then(|| decode(f)))
    });
    let path = before.split('?').next()?;
    if path.is_empty() {
        return Some((base.to_owned(), fragment));
    }
    let mut pieces = Vec::new();
    if !path.starts_with('/')
        && let Some((prefix, _)) = base.rsplit_once('/')
    {
        pieces.extend(
            prefix
                .split('/')
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
        )
    }
    for segment in path.split('/') {
        match segment {
            "" | "." => continue,
            ".." => {
                pieces.pop()?;
            }
            _ => {
                let value = decode(segment);
                if matches!(value.as_str(), "" | "." | "..") || value.contains(['/', '\\', '\0']) {
                    return None;
                }
                pieces.push(value)
            }
        }
    }
    (!pieces.is_empty()).then(|| (pieces.join("/"), fragment))
}
/// 将 ZIP 检查映射为 EPUB 自身的异常，保留具体成员名和限制。
fn check_error(err: DocumentError) -> DocumentError {
    let kind = if err.code == "file_encrypted" {
        EpubEncryptedError
    } else if err.kind == ErrorKind::ResourceLimit {
        EpubResourceLimitError
    } else {
        EpubParseError
    };
    DocumentError::format(kind, err.message)
}
/// 读取命名空间无关的普通属性，并剔除首尾空白。
fn field<'a>(n: Node<'a, '_>, key: &str) -> &'a str {
    n.attribute(key).unwrap_or("").trim()
}
struct Item<'a> {
    target: Option<String>,
    mime: String,
    fallback: &'a str,
}
/// 遍历清单回退链，只允许支持的 XHTML 或 SVG 落到书脊页，循环按不可读处理。
fn supported<'a>(mut id: &'a str, manifest: &HashMap<&str, Item<'a>>) -> Option<(String, bool)> {
    let mut visited = HashSet::new();
    while !id.is_empty() && visited.insert(id) {
        let item = manifest.get(id)?;
        if let Some(path) = &item.target
            && matches!(
                item.mime.as_str(),
                "text/html" | "application/xhtml+xml" | SVG
            )
        {
            return Some((path.clone(), item.mime == SVG));
        }
        id = item.fallback;
    }
    None
}
impl<'a> Book<'a> {
    /// 先检查整个包的目录声明和加密清单，再访问任何正文。
    pub fn open(data: &'a [u8]) -> Result<Self> {
        let max = limit(
            "epub.package.MAX_TOTAL_BYTES",
            PUBLICATION_TOTAL_BYTES as usize,
        );
        if data.len() > max {
            return Err(large(format!("max_total_bytes={max}")));
        }
        let package = Package::open(data).map_err(|e| malformed(e.message))?;
        package
            .validate_publication_limits(
                "EPUB",
                limit("epub.package.MAX_ENTRY_COUNT", PUBLICATION_ENTRIES),
                limit(
                    "epub.package.MAX_ENTRY_BYTES",
                    PUBLICATION_ENTRY_BYTES as usize,
                ) as u64,
                max as u64,
            )
            .map_err(check_error)?;
        let mut book = Self {
            package,
            cache: HashMap::new(),
            encrypted: HashSet::new(),
            assets: HashSet::new(),
            asset_bytes: 0,
            types: HashMap::new(),
            spine: vec![],
            properties: DocumentProperties::default(),
            warnings: vec![],
        };
        if book.package.contains(ENCRYPTION) {
            let bytes = book.required(ENCRYPTION)?;
            let text = xml_text(&bytes)
                .map_err(|e| encrypted(format!("Malformed EPUB encryption.xml: {e}")))?;
            let doc = xml::strict(&text, ENCRYPTION).map_err(|e| {
                if e.format == Some(EpubResourceLimitError) {
                    e
                } else if e.message.contains("DTD") {
                    encrypted("Malformed EPUB encryption.xml: DTD is not allowed")
                } else {
                    encrypted(format!("Malformed EPUB encryption.xml: {e}"))
                }
            })?;
            for n in doc
                .descendants()
                .filter(|n| n.tag_name().name() == "CipherReference")
            {
                if let Some((path, _)) = book.target(field(n, "URI"), "") {
                    book.encrypted.insert(path);
                }
            }
        }
        if book.package.contains("mimetype") {
            let data = book.required("mimetype")?;
            if !data.is_ascii() {
                return Err(malformed("mimetype is not ASCII"));
            }
            let mime = String::from_utf8_lossy(&data);
            if mime.trim() != "application/epub+zip" {
                return Err(malformed(format!("invalid mimetype '{mime}'")));
            }
        }
        let container = "META-INF/container.xml";
        let data = book.required(container)?;
        let text = xml::text(&data, container)?;
        let document = xml::strict(&text, container)?;
        let (path, _) = document
            .descendants()
            .filter(|n| n.tag_name().name() == "rootfile")
            .find_map(|n| book.target(field(n, "full-path"), ""))
            .ok_or_else(|| malformed("container.xml has no usable rootfile"))?;
        book.read_opf(&path)?;
        Ok(book)
    }
    /// 按清单顺序登记 MIME 类型，保留每个 itemref，即使该项最终无法读取。
    fn read_opf(&mut self, path: &str) -> Result<()> {
        let data = self.required(path)?;
        let text = xml::text(&data, path)?;
        let document = xml::strict(&text, path)?;
        let mut manifest = HashMap::new();
        for n in document
            .descendants()
            .filter(|n| n.tag_name().name() == "item")
        {
            let id = field(n, "id");
            let href = field(n, "href");
            if id.is_empty() || href.is_empty() || manifest.contains_key(id) {
                continue;
            }
            let fallback = field(n, "fallback");
            let target = self.target(href, path).map(|t| t.0);
            if target.is_none() && fallback.is_empty() {
                continue;
            }
            let mime = field(n, "media-type").to_ascii_lowercase();
            if let Some(key) = &target {
                self.types
                    .entry(key.clone())
                    .or_insert_with(|| mime.clone());
            }
            manifest.insert(
                id,
                Item {
                    target,
                    mime,
                    fallback,
                },
            );
        }
        let spine = document
            .descendants()
            .find(|n| n.tag_name().name() == "spine")
            .ok_or_else(|| malformed("OPF has no spine"))?;
        self.spine = spine
            .children()
            .filter(|n| n.tag_name().name() == "itemref")
            .map(|n| supported(field(n, "idref"), &manifest))
            .collect();
        if self.spine.is_empty() {
            return Err(malformed("OPF spine has no itemref"));
        }
        self.properties = properties::read(
            document.root_element(),
            self.spine.len(),
            &mut self.warnings,
        );
        Ok(())
    }
    /// 成员读取遵循已验证的声明长度，每个唯一成员只解压一次。
    fn required(&mut self, name: &str) -> Result<Arc<[u8]>> {
        if self.encrypted.contains(name) {
            return Err(encrypted(format!(
                "Encrypted EPUB resource is not supported: '{name}'"
            )));
        }
        if let Some(data) = self.cache.get(name) {
            return Ok(data.clone());
        }
        if !self.package.contains(name) {
            return Err(malformed(format!("missing required part '{name}'")));
        }
        let data: Arc<[u8]> = self
            .package
            .read(name, PUBLICATION_ENTRY_BYTES)
            .map_err(|e| {
                if e.kind == ErrorKind::ResourceLimit {
                    large(format!(
                        "member '{name}' exceeds max_entry_bytes={PUBLICATION_ENTRY_BYTES}"
                    ))
                } else {
                    malformed(format!("cannot read '{name}': {e}"))
                }
            })?
            .into();
        self.cache.insert(name.into(), data.clone());
        Ok(data)
    }
    /// 书内可选素材的损坏不影响其他章节，首次作为图像读取时扣除全书预算。
    pub fn read(&mut self, name: &str, asset: bool) -> Result<Option<Arc<[u8]>>> {
        let data = match self.required(name) {
            Err(e) if e.format == Some(EpubParseError) => return Ok(None),
            other => other?,
        };
        if asset && self.assets.insert(name.to_owned()) {
            self.asset_bytes += data.len();
            let max = limit("epub.package.MAX_ASSET_TOTAL_BYTES", 128 << 20);
            if self.asset_bytes > max {
                return Err(large(format!("max_asset_total_bytes={max}")));
            }
        }
        Ok(Some(data))
    }
    /// 目标必须实际存在于当前文档，不读取 URI 对应的本地或远程文件。
    pub fn target(&self, href: &str, base: &str) -> Option<Target> {
        resolve(href, base).filter(|(path, _)| self.package.contains(path))
    }
    /// 优先使用清单声明的类型，缺失时只推断已支持图像。
    pub fn image_type(&self, path: &str) -> Option<&str> {
        if let Some(t) = self.types.get(path).filter(|t| !t.is_empty()) {
            return t.starts_with("image/").then_some(t);
        }
        Some(
            match path.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
                "bmp" => "image/bmp",
                "gif" => "image/gif",
                "jpg" | "jpeg" => "image/jpeg",
                "png" => "image/png",
                "tif" | "tiff" => "image/tiff",
                "webp" => "image/webp",
                "svg" => SVG,
                _ => return None,
            },
        )
    }
}
