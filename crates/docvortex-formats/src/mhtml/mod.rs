//! MHTML 只解析当前归档，按 multipart/related 祖先链隔离资源作用域。
//! MIME 边界与头字段由 mail-parser 读取，数据按需解码并计入单归档预算。
use super::{HtmlSourceContext, html::resources, limit};
pub use docvortex_schema::FormatException::{MhtmlParseError, MhtmlResourceLimitError};
use docvortex_schema::{Diagnostic, DocumentError, Result};
use mail_parser::{Message, MessageParser, MessagePart, PartFlags};
use std::{
    cell::{Cell, OnceCell},
    collections::{HashMap, HashSet},
    sync::Arc,
};
use url::Url;
mod payload;

const VIRTUAL: &str = "https://mhtml.invalid/";
/// 构造可由宿主精确识别的归档格式异常。
fn invalid(text: impl Into<String>) -> DocumentError {
    DocumentError::format(MhtmlParseError, text)
}
/// 原始字节、累计解码与树形结构预算共用资源上限分类。
fn large(text: impl Into<String>) -> DocumentError {
    DocumentError::format(MhtmlResourceLimitError, text)
}
/// 只剥离最外的 MIME 尖括号，不折叠标识符大小写。
fn cid(s: &str) -> &str {
    let s = s.trim();
    let s = s.strip_prefix('<').unwrap_or(s);
    s.strip_suffix('>').unwrap_or(s)
}
/// 仅在缺少站点的归档内部使用合成绝对地址，正文链接始终保留真实来源。
fn join(base: &str, path: &str, absolute: bool) -> Option<String> {
    let path = path.trim();
    if Url::parse(path).is_ok() {
        return Some(path.to_string());
    }
    if base.is_empty() && !absolute && !path.contains("://") {
        return Some(path.to_string());
    }
    let fallback = Url::parse(VIRTUAL).ok()?;
    let relative = !base.is_empty() && Url::parse(base).is_err();
    let result = fallback.join(base).ok()?.join(path).ok()?;
    if relative && !base.starts_with("//") && result.as_str().starts_with(VIRTUAL) {
        let uri = &result.as_str()[VIRTUAL.len() - 1..];
        return Some(
            if base.starts_with('/') || path.starts_with('/') {
                uri
            } else {
                uri.trim_start_matches('/')
            }
            .to_owned(),
        );
    }
    Some(result.into())
}
/// 提取归一化类型，MIME 缺省正文按纯文本处理。
fn media(part: MessagePart<'_>) -> String {
    super::detection::media_type(part.headers())
}
/// 先检查整棵树，防止未选中分支绕过资源限额或携带损坏的外层边界。
fn validate(
    part: MessagePart<'_>,
    depth: usize,
    remaining: &mut usize,
    max_depth: usize,
) -> Result<()> {
    if *remaining == 0 || depth > max_depth || part.flags().contains(PartFlags::LIMIT_REACHED) {
        return Err(large("MHTML part count or nesting depth exceeds limit"));
    }
    *remaining -= 1;
    let kind = media(part);
    if kind.starts_with("multipart/") {
        if !part.is_multipart()
            || part.has_problems()
            || part.children().len() == 0
            || part.content_transfer_encoding().is_some_and(|s| {
                !matches!(s.to_ascii_lowercase().as_str(), "7bit" | "8bit" | "binary")
            })
        {
            return Err(invalid("Malformed MHTML multipart boundary"));
        }
        for child in part.children() {
            validate(child, depth + 1, remaining, max_depth)?
        }
    } else if part.nested().is_some()
        || matches!(
            kind.as_str(),
            "message/rfc822" | "message/global" | "message/delivery-status"
        )
    {
        return Err(invalid("Nested email messages are not MHTML resources"));
    }
    Ok(())
}
/// related 按 start 或首部件选择，alternative 从末项向前选第一个支持的类型。
fn select(part: MessagePart<'_>) -> Result<MessagePart<'_>> {
    match media(part).as_str() {
        "text/html" | "application/xhtml+xml" => return Ok(part),
        "multipart/related" => {
            let mut children = part.children();
            if let Some(start) = part.content_type().and_then(|ct| ct.attribute("start")) {
                let mut matches =
                    children.filter(|p| cid(p.content_id().unwrap_or("")) == cid(start));
                if let Some(child) = matches.next()
                    && matches.next().is_none()
                {
                    return select(child);
                }
                return Err(invalid("MHTML start must identify exactly one root part"));
            }
            if let Some(child) = children.next() {
                return select(child);
            }
        }
        "multipart/alternative" => {
            if let Some(child) = part.children().rev().find(|&p| {
                matches!(
                    media(p).as_str(),
                    "text/html"
                        | "application/xhtml+xml"
                        | "multipart/related"
                        | "multipart/alternative"
                )
            }) {
                return select(child);
            }
        }
        _ => {}
    }
    Err(invalid(
        "MHTML root does not contain a supported HTML document",
    ))
}

#[derive(Default)]
struct Scope {
    parent: Option<usize>,
    locations: HashMap<String, usize>,
    ids: HashMap<String, usize>,
}
/// 不可与其他归档混用的资源句柄。同一部件的不同引用共享解码结果。
#[derive(Debug)]
pub struct ArchivePart {
    index: usize,
    scope: usize,
    location: String,
    media_type: String,
    charset: Option<String>,
    cached: OnceCell<Result<Arc<[u8]>>>,
}
impl ArchivePart {
    /// 从 MIME 类型移除非类型参数。
    pub fn media_type(&self) -> &str {
        &self.media_type
    }
    /// 返回声明的字符集，未声明时留空。
    pub fn charset(&self) -> Option<&str> {
        self.charset.as_deref()
    }
    /// 返回用容器路径补齐的资源位置。
    pub fn source_uri(&self) -> &str {
        &self.location
    }
}
#[derive(Default)]
struct Index {
    parts: HashMap<usize, ArchivePart>,
    scopes: Vec<Scope>,
    diagnostics: Vec<Diagnostic>,
    reported: HashSet<(String, String)>,
}
impl Index {
    /// 同一诊断代码和原始引用只输出一次。
    fn report(&mut self, code: &str, reference: &str) {
        if self
            .reported
            .insert((code.to_owned(), reference.to_owned()))
        {
            self.diagnostics.push(Diagnostic::new(
                code,
                format!("MHTML resource: {reference}"),
                None,
            ))
        }
    }
    /// 递归维护容器基址，每个 related 产生子作用域，兄弟归档互不可见。
    fn build(
        &mut self,
        part: MessagePart<'_>,
        parent: Option<usize>,
        base: &str,
        root: usize,
        source: &str,
    ) -> Result<()> {
        let mut location = part.content_location().unwrap_or("");
        let mut uri = if location.is_empty() {
            base.to_owned()
        } else {
            join(base, location, false).unwrap_or_else(|| {
                self.report("mhtml_resource_invalid", location);
                location = "";
                base.into()
            })
        };
        let index = part.id() as usize;
        if index == root {
            uri = source.into()
        }
        let kind = media(part);
        if part.is_multipart() {
            let scope = if kind == "multipart/related" {
                self.scopes.push(Scope {
                    parent,
                    ..Default::default()
                });
                Some(self.scopes.len() - 1)
            } else {
                parent
            };
            for child in part.children() {
                self.build(child, scope, &uri, root, source)?
            }
            return Ok(());
        }
        if !location.is_empty() {
            let resolved = if index == root {
                join("", &uri, true)
            } else {
                join(if base.is_empty() { source } else { base }, location, true)
            };
            if let Some(value) = resolved {
                uri = value
            } else {
                self.report("mhtml_resource_invalid", location);
                location = ""
            }
        }
        let scope = parent.ok_or_else(|| invalid("Missing MHTML resource scope"))?;
        let s = &mut self.scopes[scope];
        for (table, key) in [
            (
                &mut s.locations,
                if location.is_empty() {
                    ""
                } else {
                    uri.as_str()
                },
            ),
            (&mut s.ids, cid(part.content_id().unwrap_or(""))),
        ] {
            if !key.is_empty() && table.insert(key.into(), index).is_some() {
                return Err(invalid(format!(
                    "Duplicate MHTML resource identifier: {key}"
                )));
            }
        }
        self.parts.insert(
            index,
            ArchivePart {
                index,
                scope,
                location: uri,
                media_type: kind,
                charset: part
                    .content_type()
                    .and_then(|c| c.attribute("charset"))
                    .map(str::to_ascii_lowercase),
                cached: OnceCell::new(),
            },
        );
        Ok(())
    }
}
pub struct MhtmlArchive<'a> {
    message: Message<'a>,
    index: Index,
    root: usize,
    decoded: Cell<usize>,
    pub source_context: HtmlSourceContext,
    pub subject: Option<String>,
    pub html: Arc<[u8]>,
}
impl<'a> MhtmlArchive<'a> {
    /// 限制 MIME 扫描规模，按祖先声明构建网页来源并立即校验根正文。
    pub fn new(data: &'a [u8], context: Option<&HtmlSourceContext>) -> Result<Self> {
        let max = limit("document.mhtml.MAX_ARCHIVE_BYTES", 256 << 20);
        if data.len() > max {
            return Err(large(format!("MHTML archive exceeds {max} bytes")));
        }
        let mut count = limit("document.mhtml.MAX_PARTS", 4096);
        let depth = limit("document.mhtml.MAX_DEPTH", 32);
        let required = "MHTML requires a multipart/related container";
        let message = MessageParser::new()
            .max_depth(depth + 1)
            .max_parts(count + 1)
            .max_encoded_nesting(0)
            .parse(data)
            .ok_or_else(|| invalid(required))?;
        let top = message.root_part();
        if media(top) != "multipart/related" {
            return Err(invalid(required));
        }
        validate(top, 1, &mut count, depth)?;
        let root = select(top)?;
        let fallback = top
            .headers()
            .value("Snapshot-Content-Location")
            .and_then(|v| v.as_text())
            .filter(|s| !s.is_empty())
            .or_else(|| context?.source_uri.as_deref())
            .unwrap_or("");
        let mut source = fallback.to_owned();
        let mut ancestors = std::iter::successors(Some(root), |p| p.parent()).collect::<Vec<_>>();
        while let Some(p) = ancestors.pop() {
            if let Some(loc) = p.content_location().filter(|s| !s.is_empty()) {
                source = join(&source, loc, false)
                    .ok_or_else(|| invalid("Invalid MHTML source URI: Invalid IPv6 URL"))?
            }
        }
        let root = root.id() as usize;
        let mut index = Index::default();
        index.build(top, None, fallback, root, &source)?;
        let source_context = HtmlSourceContext {
            source_uri: (!source.is_empty()).then_some(source),
            transport_encoding: index.parts[&root]
                .charset
                .clone()
                .or_else(|| context?.transport_encoding.clone()),
            local_resource_root: None,
        };
        let subject = message
            .subject()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let mut result = Self {
            message,
            index,
            root,
            source_context,
            subject,
            decoded: Cell::new(0),
            html: Arc::from([]),
        };
        result.html = result.decode(result.root())?;
        Ok(result)
    }
    /// 供长生命周期的宿主持有归档，保留原索引、已解码内容和累计资源预算。
    pub fn into_owned(self) -> MhtmlArchive<'static> {
        MhtmlArchive {
            message: self.message.into_owned(),
            index: self.index,
            root: self.root,
            decoded: self.decoded,
            source_context: self.source_context,
            subject: self.subject,
            html: self.html,
        }
    }
    /// 返回当前归档中部件的稳定序号、作用域和未经转码的 MIME 头。
    pub fn part_headers(&self, part: &ArchivePart) -> Option<(usize, usize, &[u8])> {
        self.index
            .parts
            .get(&part.index)
            .filter(|p| std::ptr::eq(*p, part))?;
        Some((
            part.index,
            part.scope,
            self.message.part(part.index as u32)?.raw_headers(),
        ))
    }
    /// 根据当前归档的序号取回部件，跨语言传递无需裸指针。
    pub fn part_by_index(&self, index: usize) -> Option<&ArchivePart> {
        self.index.parts.get(&index)
    }
    /// 返回最终选择的 HTML 部件句柄。
    pub fn root(&self) -> &ArchivePart {
        &self.index.parts[&self.root]
    }
    /// 优先按含片段的完整 URI 或 CID 查找，允许上层共享资源，禁止访问子归档。
    pub fn find(&self, reference: &str, base_href: Option<&str>) -> Option<&ArchivePart> {
        let reference = reference.trim();
        let is_cid = reference
            .get(..4)
            .is_some_and(|s| s.eq_ignore_ascii_case("cid:"));
        let source = self.source_context.source_uri.as_deref().unwrap_or("");
        let base = match base_href.filter(|s| !s.is_empty()) {
            Some(href) => join(source, href, true)?,
            None => source.into(),
        };
        let key = if is_cid {
            cid(&resources::decode(&reference[4..])).to_owned()
        } else {
            join(&base, reference, true)?
        };
        let mut current = Some(self.root().scope);
        while let Some(i) = current {
            let scope = &self.index.scopes[i];
            let found = if is_cid {
                scope
                    .ids
                    .get(&key)
                    .or_else(|| scope.locations.get(reference))
            } else {
                scope
                    .locations
                    .get(&key)
                    .or_else(|| scope.locations.get(key.split_once('#')?.0))
            };
            if let Some(part) = found {
                return self.index.parts.get(part);
            }
            current = scope.parent;
        }
        None
    }
    /// 首次访问时计费，永久格式错误也缓存，单次超预算不会回传数据。
    pub fn decode(&self, part: &ArchivePart) -> Result<Arc<[u8]>> {
        if !self
            .index
            .parts
            .get(&part.index)
            .is_some_and(|p| std::ptr::eq(p, part))
        {
            return Err(invalid("MHTML part belongs to another archive"));
        }
        part.cached
            .get_or_init(|| {
                let message = self
                    .message
                    .part(part.index as u32)
                    .ok_or_else(|| invalid("Missing MHTML part"))?;
                let bytes = payload::decode(message)
                    .map_err(|s| invalid(format!("Cannot decode MHTML part: {s}")))?;
                let size = self.decoded.get() + bytes.len();
                let max = limit("document.mhtml.MAX_DECODED_BYTES", 256 << 20);
                if size > max {
                    return Err(large(format!("MHTML decoded data exceeds {max} bytes")));
                }
                self.decoded.set(size);
                Ok(bytes)
            })
            .clone()
    }
    /// 以原始引用而非规范 URI 为键去重可恢复错误。
    pub fn report(&mut self, code: &str, reference: &str) {
        self.index.report(code, reference)
    }
    /// 按首次遇到问题的顺序读出诊断。
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.index.diagnostics
    }
}
impl resources::Archive for MhtmlArchive<'_> {
    /// 内部加载器以部件号复用图片和样式。
    fn find(&self, reference: &str, base: &str) -> Option<usize> {
        self.find(reference, Some(base)).map(|p| p.index)
    }
    /// 失效的可选资源降级，解码预算错误向外传播。
    fn part(&mut self, index: usize, reference: &str) -> Result<Option<resources::Part>> {
        let part = &self.index.parts[&index];
        match self.decode(part) {
            Ok(data) => Ok(Some(resources::Part {
                data,
                mime: part.media_type.clone(),
                charset: part.charset.clone(),
            })),
            Err(err) if err.format == Some(MhtmlParseError) => {
                self.report("mhtml_resource_invalid", reference);
                Ok(None)
            }
            Err(err) => Err(err),
        }
    }
    /// 统一合并正文查找与归档扫描诊断。
    fn report(&mut self, code: &str, reference: &str) {
        self.report(code, reference)
    }
}
#[cfg(test)]
mod tests;
