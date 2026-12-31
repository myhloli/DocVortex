//! OPF 和容器必须为严格 XML。仅正文 XHTML 在根元素可信时允许 HTML 恢复。
use super::*;
use docvortex_common::assets::xml_text;
use quick_xml::{Reader, events::Event};
use roxmltree::{Document, Error, ParsingOptions};
use std::borrow::Cow;

/// 在解析前处理字节序和 UTF 编码声明，严格拒绝无法解码的控制文件。
pub(super) fn text<'a>(data: &'a [u8], path: &str) -> Result<Cow<'a, str>> {
    xml_text(data).map_err(|e| malformed(format!("invalid XML part '{path}': {e}")))
}
struct Bounds<'a> {
    name: &'a str,
    nodes: usize,
    depth: usize,
}
impl<'a> Bounds<'a> {
    /// 各部件单独计算节点数量和深度。
    fn new(name: &'a str) -> Self {
        Self {
            name,
            nodes: limit("epub.package.MAX_XML_NODES", 2_000_000),
            depth: limit("epub.package.MAX_XML_DEPTH", 256),
        }
    }
    /// 返回包含部件路径和具体限制的协议错误。
    fn exceeded(&self) -> DocumentError {
        large(format!(
            "'{}' exceeds max_xml_nodes={}",
            self.name, self.nodes
        ))
    }
    /// 遍历时同步校验数量与深度，恢复树也接受相同的限制。
    fn visit(&self, total: usize, depth: usize) -> Result<()> {
        if total > self.nodes {
            return Err(self.exceeded());
        }
        if depth > self.depth {
            return Err(large(format!(
                "'{}' exceeds max_xml_depth={}",
                self.name, self.depth
            )));
        }
        Ok(())
    }
    /// 文档类型检查采用 XML 事件，不把注释和 CDATA 内的示例误判为 DTD。
    fn root(&self, source: &str, external: bool) -> Result<Option<String>> {
        let mut reader = Reader::from_str(source);
        loop {
            match reader.read_event() {
                Ok(Event::DocType(dt)) => {
                    if !external || dt.contains("<!ENTITY") {
                        return Err(malformed(format!(
                            "DTD declarations are not allowed in '{}'",
                            self.name
                        )));
                    }
                }
                Ok(Event::Start(n) | Event::Empty(n)) => {
                    return Ok(Some(n.local_name().as_ref().to_ascii_lowercase()));
                }
                Ok(Event::Eof) | Err(_) => return Ok(None),
                _ => {}
            }
        }
    }
    /// XML 构树阶段限制全部节点，按旧协议只对元素计算验收预算。
    fn parse<'b>(&self, source: &'b str, external: bool) -> Result<Document<'b>> {
        let opts = ParsingOptions {
            allow_dtd: external,
            nodes_limit: 8_000_001,
            ..Default::default()
        };
        let doc = Document::parse_with_options(source, opts).map_err(|e| match e {
            Error::NodesLimitReached => self.exceeded(),
            _ => malformed(format!("invalid XML part '{}': {e}", self.name)),
        })?;
        let mut stack = vec![(doc.root_element(), 1)];
        let mut count = 0;
        while let Some((n, d)) = stack.pop() {
            count += 1;
            self.visit(count, d)?;
            stack.extend(n.children().filter(|n| n.is_element()).map(|n| (n, d + 1)))
        }
        Ok(doc)
    }
}
/// 严格的容器和 OPF 检查入口，不允许任何 DTD。
pub(super) fn strict<'a>(source: &'a str, path: &str) -> Result<Document<'a>> {
    let limits = Bounds::new(path);
    limits.root(source, false)?;
    limits.parse(source, false)
}
/// 对 XHTML 和 SVG 按 XML 节点顺序投影，保留属性命名空间及子元素尾随文本。
fn markup(doc: Document<'_>) -> Markup {
    let mut tree = Markup::empty();
    let mut stack = vec![(doc.root_element(), ROOT)];
    while let Some((n, parent)) = stack.pop() {
        if n.is_text() {
            tree.append_text(parent, n.text().unwrap_or(""));
            continue;
        }
        if !n.is_element() {
            continue;
        }
        let id = tree.append_element(parent, n.tag_name().name().to_ascii_lowercase());
        for a in n.attributes() {
            let prefix = a.namespace().and_then(|uri| match uri {
                "http://www.idpf.org/2007/ops" => Some("epub"),
                "http://www.w3.org/1999/xlink" => Some("xlink"),
                "http://www.w3.org/XML/1998/namespace" => Some("xml"),
                _ => n.lookup_prefix(uri),
            });
            let key = match (prefix, a.name()) {
                (Some("xml"), "id") => XML_ID.to_owned(),
                (Some(p), name) => format!("{p}:{name}"),
                (None, name) => name.to_owned(),
            };
            tree[id].attrs.insert(key, a.value().to_owned());
        }
        stack.extend(n.children().rev().map(|n| (n, id)))
    }
    tree
}
/// XHTML 恢复仅用于正文，失效 XML 或非网页根不能凭空变成空白 HTML 文档。
pub(super) fn chapter(data: &[u8], path: &str, svg: bool) -> Result<Option<Markup>> {
    let limits = Bounds::new(path);
    let source = text(data, path)?;
    let root = limits.root(&source, true)?;
    if !svg && root.as_deref() != Some("html") {
        return Ok(None);
    }
    match limits.parse(&source, true) {
        Ok(doc) => Ok(Some(markup(doc))),
        Err(e) if !svg && e.format == Some(EpubParseError) => {
            let tree = Markup::parse_document(&source);
            let mut count = 0;
            let mut stack = vec![(ROOT, 0)];
            while let Some((n, depth)) = stack.pop() {
                if depth > 0 {
                    count += 1;
                    limits.visit(count, depth)?
                }
                stack.extend(tree.child_elements(n).map(|c| (c, depth + 1)))
            }
            Ok(Some(tree))
        }
        Err(e) => Err(e),
    }
}
