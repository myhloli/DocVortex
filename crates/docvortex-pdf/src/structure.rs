//! Tagged PDF 结构树，保留对象号、角色、逻辑页归属及可定位的局部错误。
use super::*;
use crate::unicode::{ObjectReader, entry};
use docvortex_schema::Diagnostic;
use lopdf::{Dictionary, Document, Object, ObjectId};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub const STRUCTURE_EXTENSION: &str = "docvortex_pdf_structure";
pub const MAX_STRUCTURE_DEPTH: usize = 128;
pub const MAX_STRUCTURE_NODES: usize = 100_000;

#[derive(Debug, Clone, Serialize)]
pub struct ContentReference {
    pub page_index: Option<usize>,
    pub stream: String,
    pub mcid: Option<i64>,
    pub object_id: Option<String>,
}
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum StructureChild {
    Node(Box<StructureNode>),
    Content(ContentReference),
}
#[derive(Debug, Clone, Serialize)]
pub struct StructureNode {
    pub identity: String,
    pub role: String,
    pub raw_role: String,
    pub order: usize,
    pub page_index: Option<usize>,
    pub children: Vec<StructureChild>,
    pub language: Option<String>,
    pub alt: Option<String>,
    pub actual_text: Option<String>,
    pub attributes: Map<String, Value>,
    pub namespace: Option<String>,
    pub mathml: Vec<Vec<u8>>,
    pub heading_depth: usize,
    pub valid: bool,
    pub references: Vec<String>,
}
#[derive(Debug, Clone, Serialize)]
pub struct PdfStructure {
    pub roots: Vec<StructureNode>,
    pub diagnostics: Vec<Diagnostic>,
    pub declared_ua: Option<String>,
}
impl StructureNode {
    /// 迭代结构子节点，不把字形引用与逻辑容器混在一起。
    pub fn nodes(&self) -> impl DoubleEndedIterator<Item = &StructureNode> {
        self.children.iter().filter_map(|item| match item {
            StructureChild::Node(n) => Some(&**n),
            _ => None,
        })
    }
    /// 原页标记与注释引用按照 K 数组中的顺序保留。
    pub fn references_to_content(&self) -> impl Iterator<Item = &ContentReference> {
        self.children.iter().filter_map(|item| match item {
            StructureChild::Content(r) => Some(r),
            _ => None,
        })
    }
}
impl PdfStructure {
    /// 按逻辑结构前序遍历，使用显式堆栈限定调用深度。
    pub fn nodes(&self) -> impl Iterator<Item = &StructureNode> {
        let mut pending: Vec<_> = self.roots.iter().rev().collect();
        std::iter::from_fn(move || {
            let n = pending.pop()?;
            pending.extend(n.nodes().rev());
            Some(n)
        })
    }
    /// 先从内容向祖先聚合，再向没有显式归属的子树继承页号。
    pub fn page_membership(&self) -> BTreeMap<String, BTreeSet<usize>> {
        let mut pages: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
        let nodes = self.nodes().collect::<Vec<_>>();
        for node in nodes.iter().rev() {
            let mut ids = node
                .references_to_content()
                .filter_map(|r| r.page_index)
                .collect::<BTreeSet<_>>();
            for child in node.nodes() {
                ids.extend(&pages[&child.identity])
            }
            pages.insert(node.identity.clone(), ids);
        }
        for n in nodes {
            let current = pages.get_mut(&n.identity).unwrap();
            if current.is_empty() {
                current.extend(n.page_index)
            }
            if current.is_empty() {
                continue;
            }
            for child in n.nodes() {
                if pages[&child.identity].is_empty() {
                    pages.insert(child.identity.clone(), pages[&n.identity].clone());
                }
            }
        }
        pages
    }
}
/// 以对象号和世代号区分同一 PDF 中不同版本的资源。
pub(crate) fn object_id(o: &Object) -> Option<String> {
    o.as_reference()
        .ok()
        .map(|(id, generation)| format!("{id}:{generation}"))
}
/// 解引用后取数组或单个子元素，同时保留独立字典的引用身份。
fn entries<'a>(doc: &'a Document, v: Option<&'a Object>) -> &'a [Object] {
    let Some(v) = v else { return &[] };
    match doc.dereference(v) {
        Ok((_, Object::Array(items))) => items,
        _ => std::slice::from_ref(v),
    }
}
/// 字符串优先按 PDFDocEncoding 或字节序标志解码，未定义字节回退有损 UTF-8。
pub(crate) fn pdf_text(value: &Object) -> String {
    match value {
        Object::Name(bytes) => format!("/{}", String::from_utf8_lossy(bytes)),
        Object::String(data, _) => lopdf::decode_text_string(value)
            .unwrap_or_else(|_| String::from_utf8_lossy(data).into_owned()),
        Object::Integer(v) => v.to_string(),
        Object::Real(v) => v.to_string(),
        Object::Boolean(v) => if *v { "True" } else { "False" }.into(),
        _ => String::new(),
    }
}
/// 名称字段在结构协议中不带 PDF 字典的斜线前缀。
fn name(v: Option<&Object>) -> String {
    v.map(pdf_text)
        .unwrap_or_default()
        .trim_start_matches('/')
        .to_owned()
}
/// 只复制有限层数的直接属性，遇到间接对象时保留身份。
pub fn plain_value(o: &Object, depth: usize) -> Value {
    if depth > 8 {
        return Value::Null;
    }
    match o {
        Object::Null => Value::Null,
        Object::Boolean(b) => json!(b),
        Object::Integer(n) => json!(n),
        Object::Real(n) => json!(n),
        Object::Name(_) | Object::String(..) => Value::String(pdf_text(o)),
        Object::Reference(_) => json!({"object":object_id(o)}),
        Object::Array(a) => Value::Array(
            a.iter()
                .take(4096)
                .map(|item| plain_value(item, depth + 1))
                .collect(),
        ),
        Object::Dictionary(d) | Object::Stream(lopdf::Stream { dict: d, .. }) => Value::Object(
            d.iter()
                .map(|(k, v)| {
                    (
                        String::from_utf8_lossy(k)
                            .trim_start_matches('/')
                            .to_string(),
                        plain_value(v, depth + 1),
                    )
                })
                .collect(),
        ),
    }
}
/// 页面没有直接流引用时沿用原协议的页作用域名称。
fn stream_name(page: Option<usize>) -> String {
    page.map_or_else(|| "page:None".into(), |i| format!("page:{i}"))
}

struct Reader<'a> {
    doc: &'a Document,
    pages: &'a [ObjectId],
    page_ids: HashMap<ObjectId, usize>,
    roles: Option<&'a Dictionary>,
    classes: Option<&'a Dictionary>,
    seen: HashSet<String>,
    diagnostics: Vec<Diagnostic>,
    parents: HashMap<i64, &'a Object>,
    owners: HashMap<String, BTreeSet<usize>>,
    order: usize,
}
impl<'a> Reader<'a> {
    /// 建立页号索引和父树反向索引，为缺少 Pg 的结构元素恢复唯一归属。
    fn new(reader: &'a ObjectReader, root: &'a Dictionary) -> Self {
        let doc = &reader.doc;
        let pages = &reader.page_ids;
        let mut result = Self {
            doc,
            pages,
            page_ids: pages.iter().enumerate().map(|(i, &id)| (id, i)).collect(),
            roles: entry(doc, root, b"RoleMap").and_then(|o| o.as_dict().ok()),
            classes: entry(doc, root, b"ClassMap").and_then(|o| o.as_dict().ok()),
            seen: HashSet::new(),
            diagnostics: vec![],
            parents: HashMap::new(),
            owners: HashMap::new(),
            order: 0,
        };
        if let Ok(tree) = root.get(b"ParentTree") {
            result.number_tree(tree, &mut HashSet::new(), 0)
        }
        for (index, &id) in pages.iter().enumerate() {
            let Ok(page) = doc.get_dictionary(id) else {
                continue;
            };
            if let Some(owners) = result.page_parents(page) {
                for owner in owners {
                    result
                        .owners
                        .entry(object_id(owner).unwrap_or_default())
                        .or_default()
                        .insert(index);
                }
            }
        }
        result
    }
    /// 受损语义只产生局部诊断，不阻止同页原生几何的使用。
    fn warn(&mut self, message: impl Into<String>, page: Option<usize>) {
        self.diagnostics
            .push(Diagnostic::new("pdf_structure_invalid", message, page))
    }
    /// 数字树允许跨子节点引用，只有第一次访问会解析该节点。
    fn number_tree(&mut self, obj: &'a Object, seen: &mut HashSet<ObjectId>, depth: usize) {
        if depth >= MAX_STRUCTURE_DEPTH {
            return;
        }
        if let Ok(id) = obj.as_reference()
            && !seen.insert(id)
        {
            self.warn("ParentTree contains a repeated reference", None);
            return;
        }
        let Ok((_, Object::Dictionary(d))) = self.doc.dereference(obj) else {
            return;
        };
        if let Some(Object::Array(items)) = entry(self.doc, d, b"Nums") {
            for [key, value] in items.as_chunks::<2>().0.iter().take(MAX_STRUCTURE_NODES) {
                if let Ok(k) = key.as_i64() {
                    self.parents.insert(k, value);
                }
            }
        }
        if let Some(Object::Array(items)) = entry(self.doc, d, b"Kids") {
            for child in items {
                self.number_tree(child, seen, depth + 1)
            }
        }
    }
    /// ParentTree 既可归属于页面也可归属于 Form 流。
    fn page_parents(&self, container: &Dictionary) -> Option<&'a [Object]> {
        let index = container.get(b"StructParents").ok()?.as_i64().ok()?;
        self.doc
            .dereference(self.parents.get(&index)?)
            .ok()?
            .1
            .as_array()
            .ok()
            .map(Vec::as_slice)
    }
    /// 已指明父节点的 MCID 必须属于当前结构元素，缺失的父项保持可用。
    fn parent_matches(
        &self,
        page: Option<usize>,
        mcid: i64,
        owner: &str,
        stream: Option<&Object>,
    ) -> bool {
        let container = if let Some(stream) = stream {
            match self.doc.dereference(stream) {
                Ok((_, Object::Dictionary(d))) => d,
                Ok((_, Object::Stream(s))) => &s.dict,
                _ => return false,
            }
        } else if let Some(p) = page
            .and_then(|i| self.pages.get(i))
            .and_then(|&id| self.doc.get_dictionary(id).ok())
        {
            p
        } else {
            return false;
        };
        self.page_parents(container)
            .and_then(|a| a.get(mcid as usize))
            .and_then(object_id)
            .is_none_or(|id| id == owner)
    }
    /// 按命名空间和全局角色映射解析，角色与命名空间组合重复即为环。
    fn role(&self, element: &'a Dictionary, raw: &str) -> (String, Option<String>, bool) {
        let mut role = raw.to_string();
        let mut ns = element.get(b"NS").ok();
        let mut visited = HashSet::new();
        for _ in 0..MAX_STRUCTURE_DEPTH {
            let space = ns.and_then(|o| self.doc.dereference(o).ok()?.1.as_dict().ok());
            let uri = space
                .filter(|d| !d.is_empty())
                .map(|d| d.get(b"NS").ok().map(pdf_text).unwrap_or_default());
            let id = ns
                .and_then(object_id)
                .or_else(|| uri.clone())
                .unwrap_or_default();
            if !visited.insert((id, role.clone())) {
                return (role, uri, false);
            }
            let mapping = if let Some(space) = space {
                entry(self.doc, space, b"RoleMapNS").and_then(|v| v.as_dict().ok())
            } else {
                self.roles
            };
            let Some(target) = mapping.and_then(|m| entry(self.doc, m, role.as_bytes())) else {
                return (role, uri, true);
            };
            if let Object::Array(items) = target
                && let [value, next] = items.as_slice()
            {
                role = name(Some(value));
                ns = Some(next);
            } else {
                role = name(Some(target))
            }
        }
        (role, None, false)
    }
    /// 依次应用属性类和直接属性，同属主字段以后出现的值为准。
    fn attributes(&self, element: &'a Dictionary) -> Map<String, Value> {
        let mut output = Map::new();
        let classes = entries(self.doc, element.get(b"C").ok())
            .iter()
            .filter_map(|o| self.classes?.get(o.as_name().ok()?).ok());
        for source in classes.chain(element.get(b"A").ok()) {
            for attribute in entries(self.doc, Some(source)) {
                let Ok((_, item @ Object::Dictionary(d))) = self.doc.dereference(attribute) else {
                    continue;
                };
                let owner = name(d.get(b"O").ok());
                if let Value::Object(fields) = plain_value(item, 0) {
                    output
                        .entry(owner)
                        .or_insert_with(|| json!({}))
                        .as_object_mut()
                        .unwrap()
                        .extend(fields)
                }
            }
        }
        output
    }
    /// 只接收受限大小的关联文件，依据扩展名、媒体类型或内容判定 MathML。
    fn mathml(&self, d: &'a Dictionary) -> Vec<Vec<u8>> {
        entries(self.doc, d.get(b"AF").ok())
            .iter()
            .filter_map(|file| {
                let spec = self.doc.dereference(file).ok()?.1.as_dict().ok()?;
                let embedded = entry(self.doc, spec, b"EF")?.as_dict().ok()?;
                let stream = entry(self.doc, embedded, b"UF")
                    .or_else(|| entry(self.doc, embedded, b"F"))?
                    .as_stream()
                    .ok()?;
                let data = stream.get_plain_content_with_limit(4 * 1024 * 1024).ok()?;
                let file = spec
                    .get(b"UF")
                    .or_else(|_| spec.get(b"F"))
                    .ok()
                    .map(pdf_text)
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let kind = name(stream.dict.get(b"Subtype").ok()).to_ascii_lowercase();
                ([".xml", ".mml", ".mathml"]
                    .iter()
                    .any(|suffix| file.ends_with(suffix))
                    || kind.contains("mathml")
                    || data[..data.len().min(4096)]
                        .windows(4)
                        .any(|s| s.eq_ignore_ascii_case(b"math")))
                .then_some(data)
            })
            .collect()
    }
    /// 显式 Pg 覆盖继承值；失效引用不会绑定到上一页。
    fn page(&self, d: &Dictionary, default: Option<usize>) -> Option<usize> {
        if let Ok(obj) = d.get(b"Pg") {
            self.page_ids.get(&obj.as_reference().ok()?).copied()
        } else {
            default
        }
    }
    /// 读取逻辑容器及 K 中的 MCID、MCR、OBJR，局部记录无效引用不破坏同级顺序。
    fn node(
        &mut self,
        src: &'a Object,
        path: String,
        inherited: Option<usize>,
        language: Option<&str>,
        depth: usize,
        heading_depth: usize,
    ) -> Option<StructureNode> {
        let identity = object_id(src).unwrap_or(path);
        if depth >= MAX_STRUCTURE_DEPTH
            || self.order >= MAX_STRUCTURE_NODES
            || !self.seen.insert(identity.clone())
        {
            self.warn(
                format!("Repeated or excessive structure node {identity}"),
                inherited,
            );
            return None;
        }
        let doc = self.doc;
        let Ok((_, Object::Dictionary(element))) = doc.dereference(src) else {
            self.warn(format!("Invalid structure node {identity}"), inherited);
            return None;
        };
        let page_index = self.page(element, inherited).or_else(|| {
            self.owners
                .get(&identity)
                .filter(|s| s.len() == 1)?
                .first()
                .copied()
        });
        let text = |key: &[u8]| entry(doc, element, key).map(pdf_text);
        let language = text(b"Lang").or_else(|| language.map(str::to_string));
        let raw_role = name(element.get(b"S").ok());
        let (role, namespace, mut valid) = self.role(element, &raw_role);
        let order = self.order;
        self.order += 1;
        let mut children = Vec::new();
        for (i, item) in entries(doc, element.get(b"K").ok()).iter().enumerate() {
            let Ok((_, child)) = doc.dereference(item) else {
                valid = false;
                continue;
            };
            match child {
                Object::Integer(n) => {
                    valid = valid && self.parent_matches(page_index, *n, &identity, None);
                    children.push(StructureChild::Content(ContentReference {
                        page_index,
                        stream: stream_name(page_index),
                        mcid: Some(*n),
                        object_id: None,
                    }))
                }
                Object::Dictionary(d) => {
                    let kind = name(d.get(b"Type").ok());
                    if matches!(kind.as_str(), "MCR" | "OBJR") {
                        let page_index = self.page(d, page_index);
                        let original = d.get(b"Stm").ok();
                        let stream = original
                            .and_then(object_id)
                            .unwrap_or_else(|| stream_name(page_index));
                        let (mcid, object_id) = if kind == "MCR" {
                            let Some(n) = d.get(b"MCID").ok().and_then(|v| v.as_i64().ok()) else {
                                valid = false;
                                continue;
                            };
                            valid =
                                valid && self.parent_matches(page_index, n, &identity, original);
                            (Some(n), None)
                        } else {
                            (
                                None,
                                Some(d.get(b"Obj").ok().and_then(object_id).unwrap_or_default()),
                            )
                        };
                        children.push(StructureChild::Content(ContentReference {
                            page_index,
                            stream,
                            mcid,
                            object_id,
                        }));
                    } else if let Some(n) = self.node(
                        item,
                        format!("{identity}/{i}"),
                        page_index,
                        language.as_deref(),
                        depth + 1,
                        heading_depth + usize::from(role == "Sect"),
                    ) {
                        children.push(StructureChild::Node(Box::new(n)))
                    } else {
                        valid = false
                    }
                }
                _ => valid = false,
            }
        }
        if !valid {
            self.warn(
                format!("Invalid role mapping or child reference in {identity}"),
                page_index,
            )
        }
        let references = entries(doc, element.get(b"Ref").ok())
            .iter()
            .map(|o| object_id(o).unwrap_or_default())
            .collect();
        Some(StructureNode {
            identity,
            role,
            raw_role,
            order,
            page_index,
            children,
            language,
            alt: text(b"Alt"),
            actual_text: text(b"ActualText"),
            attributes: self.attributes(element),
            namespace,
            mathml: self.mathml(element),
            heading_depth,
            valid,
            references,
        })
    }
}
/// 在 XMP 的 PDF/UA 命名空间查找 part 元素或属性，优先元素文本。
fn declared_ua(doc: &Document, catalog: &Dictionary) -> Option<String> {
    let bytes = entry(doc, catalog, b"Metadata")?
        .as_stream()
        .ok()?
        .get_plain_content_with_limit(16 * 1024 * 1024)
        .ok()?;
    let xml = roxmltree::Document::parse(std::str::from_utf8(&bytes).ok()?).ok()?;
    let key = ("http://www.aiim.org/pdfua/ns/id/", "part");
    xml.descendants()
        .filter(|n| n.has_tag_name(key))
        .find_map(|n| n.text())
        .or_else(|| xml.descendants().find_map(|n| n.attribute(key)))
        .map(str::to_string)
}
/// 无结构树时返回空值。读取完成后的节点和错误可在关闭文档后独立使用。
pub fn read_pdf_structure(document: &PdfDocument) -> Option<PdfStructure> {
    let src = document.reader()?;
    let doc = &src.doc;
    let catalog = doc.catalog().ok()?;
    let root = entry(doc, catalog, b"StructTreeRoot")?.as_dict().ok()?;
    let mut parser = Reader::new(src, root);
    let language = catalog
        .get(b"Lang")
        .ok()
        .map(pdf_text)
        .filter(|v| !v.is_empty());
    let roots = entries(doc, root.get(b"K").ok())
        .iter()
        .enumerate()
        .filter_map(|(i, k)| parser.node(k, format!("root/{i}"), None, language.as_deref(), 0, 0))
        .collect();
    Some(PdfStructure {
        roots,
        diagnostics: parser.diagnostics,
        declared_ua: declared_ua(doc, catalog),
    })
}
