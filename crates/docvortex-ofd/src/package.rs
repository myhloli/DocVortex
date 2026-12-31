//! 只允许包内引用。资源第一次实际读取时计费，允许在不同作用域重用字节。
use super::*;
use docvortex_common::{assets::xml_text, unicode::repr};
use docvortex_formats::{
    detection::OFD_NS,
    package::{PUBLICATION_ENTRY_BYTES, PUBLICATION_TOTAL_BYTES, Package},
};
use percent_encoding::percent_decode_str;
use roxmltree::{Document, Node};
use std::{
    borrow::Cow,
    cell::{Cell, OnceCell},
    collections::HashMap,
};
pub(crate) type El<'a> = Node<'a, 'a>;

pub(crate) trait Element<'a>: Copy {
    /// 按本地名处理不同版本的 OFD 前缀。
    fn name(self) -> &'a str;
    /// 返回首个直接元素子节点。
    fn child(self, key: &str) -> Option<El<'a>>;
    /// 按文档顺序在子树中寻找，包含自身。
    fn find(self, key: &str) -> Option<El<'a>>;
    /// 枚举直接元素，过滤空白文本和注释。
    fn elements(self) -> impl Iterator<Item = El<'a>>;
    /// 合并嵌套文本并清理两端的空白。
    fn content(self) -> String;
    /// 获取直接子节点完整正文。
    fn value(self, key: &str) -> String;
    /// 将可选属性缺省为空串。
    fn attr(self, key: &str) -> &'a str;
    /// 获取非负对象编号。
    fn number(self, key: &str) -> Option<usize>;
}
impl<'a> Element<'a> for El<'a> {
    /// 读取不带命名空间的局部名。
    fn name(self) -> &'a str {
        self.tag_name().name()
    }
    /// 只匹配直接子元素。
    fn child(self, key: &str) -> Option<Self> {
        self.elements().find(|c| c.name() == key)
    }
    /// 提取包含自身的首个匹配元素。
    fn find(self, key: &str) -> Option<Self> {
        self.descendants()
            .find(|c| c.is_element() && c.name() == key)
    }
    /// 忽略格式化空白和其它非元素。
    fn elements(self) -> impl Iterator<Item = Self> {
        self.children().filter(|c| c.is_element())
    }
    /// 依次拼接所有文本节点。
    fn content(self) -> String {
        self.descendants()
            .filter(Node::is_text)
            .filter_map(|n| n.text())
            .collect::<String>()
            .trim()
            .to_owned()
    }
    /// 缺失节点使用空串。
    fn value(self, key: &str) -> String {
        self.child(key).map_or_else(String::new, |n| n.content())
    }
    /// 可选属性读取保持原文空白。
    fn attr(self, key: &str) -> &'a str {
        self.attribute(key).unwrap_or_default()
    }
    /// 无法转换的编号不建立映射。
    fn number(self, key: &str) -> Option<usize> {
        self.attr(key).trim().parse().ok()
    }
}
/// 按 POSIX 文档路径解析引用，禁止网络、查询和越界。片段不参与成员选择。
pub(crate) fn resolve(base: &str, value: &str) -> Option<String> {
    let raw = percent_decode_str(value.trim())
        .decode_utf8_lossy()
        .replace('\\', "/");
    if raw.is_empty() {
        return None;
    }
    let raw = raw
        .split('#')
        .next()?
        .trim_start_matches(|c: char| c <= ' ');
    let (path, query) = raw.split_once('?').unwrap_or((raw, ""));
    let head = path.split('/').next()?;
    if !query.is_empty()
        || path.starts_with("//") && !path.starts_with("///")
        || head.split_once(':').is_some_and(|(prefix, _)| {
            prefix.starts_with(|c: char| c.is_ascii_alphabetic())
                && prefix
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        })
    {
        return None;
    }
    let absolute = path.starts_with('/');
    let mut result = vec![];
    if !absolute && let Some((parent, _)) = base.rsplit_once('/') {
        result.extend(parent.split('/').filter(|s| !s.is_empty()))
    }
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if result.pop().is_none() && !absolute {
                    return None;
                }
            }
            p => result.push(p),
        }
    }
    (!result.is_empty()).then(|| result.join("/"))
}

#[derive(Default)]
struct Part {
    data: OnceCell<Vec<u8>>,
    text: OnceCell<String>,
    charged: Cell<bool>,
}
pub(crate) struct Archive<'a> {
    zip: Package<'a>,
    parts: HashMap<String, Part>,
    total: Cell<usize>,
    assets: Cell<usize>,
}
pub(crate) struct DocRef {
    pub part: String,
    pub metadata: HashMap<String, String>,
    pub keywords: Vec<String>,
}
impl<'a> Archive<'a> {
    /// 校验压缩方法、成员名及全包预算，不预先解压正文。
    pub fn open(bytes: &'a [u8]) -> Result<Self> {
        if bytes.len() as u64 > PUBLICATION_TOTAL_BYTES {
            return Err(exceeded(format!(
                "max_total_bytes={PUBLICATION_TOTAL_BYTES}"
            )));
        }
        let zip = Package::open(bytes).map_err(malformed)?;
        zip.validate_publication("OFD").map_err(|e| {
            DocumentError::format(
                match e.code.as_str() {
                    "file_encrypted" => FormatException::OfdEncryptedError,
                    "resource_limit" => FormatException::OfdResourceLimitError,
                    _ => FormatException::OfdParseError,
                },
                e.message,
            )
        })?;
        if !zip.contains("OFD.xml") {
            return Err(malformed("missing required root 'OFD.xml'"));
        }
        let parts = zip
            .entries
            .keys()
            .map(|k| (k.clone(), Part::default()))
            .collect();
        Ok(Self {
            zip,
            parts,
            total: Cell::new(0),
            assets: Cell::new(0),
        })
    }
    /// 校验必需的资源节点实际指向已存在的包内成员。
    pub fn location(&self, base: &str, element: El<'_>) -> Result<String> {
        resolve(base, &element.content())
            .filter(|p| self.zip.contains(p))
            .ok_or_else(|| malformed(format!("invalid required location from {}", repr(base))))
    }
    /// 原图、字库与生成的页面共用同一份预算。
    pub fn charge(&self, n: usize) -> Result<()> {
        let max = limit("ofd.package.MAX_ASSET_TOTAL_BYTES", 128 << 20);
        let next = self.assets.get().saturating_add(n);
        if next > max {
            return Err(exceeded(format!("max_asset_total_bytes={max}")));
        }
        self.assets.set(next);
        Ok(())
    }
    /// 返回已缓存成员，读取失败的可选字库允许回退。
    fn read(&self, name: &str, required: bool, asset: bool) -> Result<Option<&[u8]>> {
        let Some(part) = self.parts.get(name) else {
            return if required {
                Err(malformed(format!("missing required part {}", repr(name))))
            } else {
                Ok(None)
            };
        };
        if part.data.get().is_none() {
            let buf = match self.zip.read(name, PUBLICATION_ENTRY_BYTES) {
                Ok(v) => v,
                Err(e) if required => {
                    return Err(malformed(format!("cannot read {}: {e}", repr(name))));
                }
                Err(_) => return Ok(None),
            };
            let next = self.total.get() + buf.len();
            if next as u64 > PUBLICATION_TOTAL_BYTES {
                return Err(DocumentError::format(
                    FormatException::OfdResourceLimitError,
                    format!(
                        "OFD resource limit exceeded while reading {}: max_total_bytes={PUBLICATION_TOTAL_BYTES}",
                        repr(name)
                    ),
                ));
            }
            self.total.set(next);
            let _ = part.data.set(buf);
        }
        let data = part.data.get().unwrap();
        if asset && !part.charged.get() {
            self.charge(data.len())?;
            part.charged.set(true);
        }
        Ok(Some(data))
    }
    /// 多页引用同一图片或字库不会重复计费。
    pub fn asset(&self, part: &str, required: bool) -> Result<Option<&[u8]>> {
        self.read(part, required, true)
    }
    /// 借用解压缓冲区，非 UTF-8 编码的 XML 仅转码一次。禁用 DTD 和实体展开。
    pub fn xml(&self, name: &str) -> Result<Document<'_>> {
        let data = self.read(name, true, false)?.unwrap();
        let invalid = |msg: String| malformed(format!("invalid XML part {}: {msg}", repr(name)));
        let text = match xml_text(data).map_err(|e| invalid(e.to_string()))? {
            Cow::Borrowed(s) => s,
            Cow::Owned(s) => self.parts[name].text.get_or_init(|| s),
        };
        let doc = Document::parse(text).map_err(|e| match e {
            roxmltree::Error::DtdDetected => {
                malformed(format!("DTD is not allowed in {}", repr(name)))
            }
            _ => invalid(xml_message(text, e)),
        })?;
        let mut stack = vec![doc.root().elements()];
        let mut count = 0;
        while let Some(iter) = stack.last_mut() {
            if let Some(node) = iter.next() {
                count += 1;
                if count > 2_000_000 {
                    return Err(exceeded(format!(
                        "{} exceeds max_xml_nodes=2000000",
                        repr(name)
                    )));
                }
                if stack.len() > 256 {
                    return Err(exceeded(format!(
                        "{} exceeds max_xml_depth=256",
                        repr(name)
                    )));
                }
                stack.push(node.elements());
            } else {
                stack.pop();
            }
        }
        drop(stack);
        Ok(doc)
    }
    /// 正文、资源、模板和页面均需声明受支持的命名空间。
    pub fn ofd_xml(&self, name: &str) -> Result<Document<'_>> {
        let doc = self.xml(name)?;
        let ns = doc
            .root_element()
            .tag_name()
            .namespace()
            .unwrap_or_default();
        if !OFD_NS.contains(&ns) {
            return Err(malformed(format!(
                "unsupported namespace {} in {}",
                repr(ns),
                repr(name)
            )));
        }
        Ok(doc)
    }
    /// 保留多文档顺序和每份声明元数据。不执行签章内容或解析外部引用。
    pub fn documents(&self) -> Result<Vec<DocRef>> {
        let doc = self.xml("OFD.xml")?;
        let root = doc.root_element();
        let ns = root.tag_name().namespace().unwrap_or_default();
        if root.name() != "OFD" || !OFD_NS.contains(&ns) {
            return Err(malformed(format!(
                "unsupported root namespace {}",
                repr(ns)
            )));
        }
        let version = root.attr("Version").trim();
        if version != "1"
            && !version
                .strip_prefix("1.")
                .is_some_and(|v| !v.is_empty() && v.bytes().all(|x| x.is_ascii_digit()))
        {
            return Err(parse_error(format!(
                "Unsupported OFD version: {}",
                if version.is_empty() {
                    "<missing>"
                } else {
                    version
                }
            )));
        }
        if !matches!(version, "1.0" | "1.1" | "1.2") {
            log::warn!(
                "OFD_COMPAT_VERSION: parsing unrecognized 1.x version {}",
                repr(version)
            )
        }
        let kind = root
            .attribute("DocType")
            .filter(|v| !v.is_empty())
            .unwrap_or("OFD")
            .trim()
            .to_uppercase();
        if !matches!(kind.as_str(), "OFD" | "OFD-A") {
            return Err(parse_error(format!(
                "Unsupported OFD DocType: {}",
                repr(&kind)
            )));
        }
        let mut refs = vec![];
        for body in root.elements().filter(|n| n.name() == "DocBody") {
            if refs.len() >= 10_000 {
                return Err(exceeded("max_document_count=10000"));
            }
            let part = resolve("OFD.xml", &body.value("DocRoot"))
                .ok_or_else(|| malformed("DocBody has invalid DocRoot"))?;
            let mut metadata = HashMap::new();
            let mut keywords = vec![];
            if let Some(info) = body.child("DocInfo") {
                for k in [
                    "Title",
                    "Author",
                    "Subject",
                    "Keywords",
                    "DocUsage",
                    "Creator",
                    "CreatorVersion",
                    "DocID",
                    "CreationDate",
                    "ModDate",
                    "Abstract",
                ] {
                    let v = info.value(k);
                    if !v.is_empty() {
                        metadata.insert(k.to_owned(), v);
                    }
                }
                if let Some(node) = info.child("Keywords") {
                    keywords = node
                        .elements()
                        .filter(|c| c.name() == "Keyword")
                        .map(Element::content)
                        .filter(|v| !v.is_empty())
                        .collect();
                }
            }
            refs.push(DocRef {
                part,
                metadata,
                keywords,
            });
        }
        if refs.is_empty() {
            return Err(malformed("OFD.xml has no DocBody"));
        }
        Ok(refs)
    }
}
/// 对被截断的起始标签补充与旧读取器相同的位置及名称。其它错误采用解析器自身的详细信息。
fn xml_message(text: &str, error: roxmltree::Error) -> String {
    if let Some((prefix, tag)) = text.rsplit_once('<')
        && !tag.is_empty()
        && tag
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | ':' | '-' | '.'))
    {
        let row = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
        let col = text.rsplit('\n').next().unwrap().chars().count() + 1;
        return format!(
            "Couldn't find end of Start Tag {tag} line {row}, line {row}, column {col} (<string>, line {row})"
        );
    }
    error.to_string()
}
impl Archive<'_> {
    /// 判断已经预检的成员是否存在，不解压内容。
    pub fn contains(&self, name: &str) -> bool {
        self.zip.contains(name)
    }
}
