//! 原件内容流提供 Form 调用作用域，PDFium 提供页面实际绘制顺序、标记和原始字符归属。
use super::*;
use crate::structure::{ContentReference, object_id, pdf_text};
use crate::unicode::{entry, name};
use lopdf::{Dictionary, Document, Object, content::Content};
use raw::{NodeKind, PageNode};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
const MAX_NODES: usize = 1_000_000;
const MAX_DEPTH: usize = 64;
const MAX_CONTENT: usize = 128 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct ContentMark(
    pub String,
    pub i32,
    pub Option<String>,
    pub Option<String>,
    pub Option<String>,
    pub Option<String>,
    pub usize,
    pub Vec<usize>,
);
#[derive(Debug, Clone, Serialize)]
pub struct MarkedObject {
    pub index: usize,
    pub kind: i32,
    pub stream: String,
    pub occurrence: Vec<usize>,
    pub mcid: i32,
    pub bbox: Option<Box4>,
    pub chars: Vec<Char>,
    pub raw_indices: BTreeSet<usize>,
    pub path_index: Option<usize>,
    pub artifact: bool,
    pub artifact_subtype: Option<String>,
    pub marks: Vec<Arc<ContentMark>>,
}
#[derive(Debug, Clone, Serialize)]
pub struct MarkedPage {
    pub page_index: usize,
    pub size: Size,
    pub objects: Vec<MarkedObject>,
    pub geometry: PdfPageTextGeometry,
    pub annotations: BTreeMap<String, (Box4, Option<String>)>,
    pub available: bool,
}
impl MarkedPage {
    /// MCID 仅在所属流和原页中有效，工件不参与结构引用解析。
    pub fn resolve(&self, r: &ContentReference) -> Vec<&MarkedObject> {
        let Some(n) = r.mcid.filter(|_| r.page_index == Some(self.page_index)) else {
            return vec![];
        };
        self.objects
            .iter()
            .filter(|o| o.stream == r.stream && i64::from(o.mcid) == n && !o.artifact)
            .collect()
    }
}
/// 保持原始字符编号，在没有合并记录时使用单个 char_idx。
fn indices(c: &Char) -> &[usize] {
    if c.source_indices.is_empty() {
        std::slice::from_ref(&c.char_idx)
    } else {
        &c.source_indices
    }
}
/// 解码 PDFDocEncoding 与带前缀的 Unicode 属性，未提供的属性维持空值。
fn property(bytes: &Option<Vec<u8>>) -> Option<String> {
    bytes
        .as_ref()
        .map(|v| pdf_text(&Object::string_literal(v.clone())))
}
/// 按实际调用顺序建立 Form 作用域，单个资源在不同位置出现时分别登记。
fn walk_forms(
    doc: &Document,
    resources: &Dictionary,
    source: &[u8],
    parent: &[usize],
    active: &mut HashSet<String>,
    streams: &mut HashMap<Vec<usize>, String>,
) -> Result<()> {
    if parent.len() >= MAX_DEPTH {
        return Ok(());
    }
    let Some(Object::Dictionary(externals)) = entry(doc, resources, b"XObject") else {
        return Ok(());
    };
    if !externals.iter().any(|(_,x)|matches!(doc.dereference(x),Ok((_,Object::Stream(s))) if name(doc,&s.dict,b"Subtype")==b"Form")){return Ok(())}
    let content = Content::decode(source).map_err(|e| invalid(e.to_string()))?;
    let mut index = 0;
    for op in content.operations {
        if op.operator != "Do" {
            continue;
        }
        let Some(key) = op.operands.first().and_then(|o| o.as_name().ok()) else {
            continue;
        };
        let Ok(obj) = externals.get(key) else {
            continue;
        };
        let Ok((_, Object::Stream(stream))) = doc.dereference(obj) else {
            continue;
        };
        if name(doc, &stream.dict, b"Subtype") != b"Form" {
            continue;
        }
        if streams.len() >= MAX_NODES {
            return Err(invalid("PDF marked-content object limit exceeded"));
        }
        let mut path = parent.to_vec();
        path.push(index);
        index += 1;
        let id = object_id(obj).unwrap_or_else(|| {
            let ids = path
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            format!("form:({ids}{})", if path.len() == 1 { "," } else { "" })
        });
        streams.insert(path.clone(), id.clone());
        if active.insert(id.clone()) {
            let resources = entry(doc, &stream.dict, b"Resources")
                .and_then(|o| o.as_dict().ok())
                .unwrap_or(resources);
            let data = stream
                .get_plain_content_with_limit(MAX_CONTENT)
                .map_err(|e| invalid(e.to_string()))?;
            walk_forms(doc, resources, &data, &path, active, streams)?;
            active.remove(&id);
        }
    }
    Ok(())
}
/// 注释使用原件间接引用作键，坐标映射至页面视觉坐标系。
fn annotations(
    doc: &Document,
    source: &Dictionary,
    g: PageGeometry,
) -> BTreeMap<String, (Box4, Option<String>)> {
    let Some(Object::Array(items)) = entry(doc, source, b"Annots") else {
        return BTreeMap::new();
    };
    items
        .iter()
        .filter_map(|o| {
            let d = doc.dereference(o).ok()?.1.as_dict().ok()?;
            let [a, b, c, e] = entry(doc, d, b"Rect")?.as_array().ok()?.as_slice() else {
                return None;
            };
            let rect = [
                a.as_float_f64().ok()?,
                b.as_float_f64().ok()?,
                c.as_float_f64().ok()?,
                e.as_float_f64().ok()?,
            ];
            let target = entry(doc, d, b"A")
                .and_then(|a| a.as_dict().ok()?.get(b"URI").ok())
                .map(pdf_text)
                .filter(|v| !v.is_empty());
            Some((
                object_id(o).unwrap_or_default(),
                (objects::mapped(rect, objects::IDENTITY, g), target),
            ))
        })
        .collect()
}
/// 由原始字形编号反查文字对象，生成的换行与空白沿用上一对象。
fn assign(
    geometry: &PdfPageTextGeometry,
    owners: &[Option<usize>],
    count: usize,
) -> Result<Vec<Vec<Char>>> {
    let mut chars = vec![Vec::new(); count];
    let mut previous = None;
    for ch in &geometry.chars {
        let blank = ch.text.trim().is_empty();
        let mut target = indices(ch)
            .iter()
            .find_map(|&i| owners.get(i).copied().flatten());
        if target.is_none() && (ch.is_generated == Some(true) || blank) {
            target = previous
        }
        if let Some(i) = target {
            chars[i].push(ch.clone())
        } else if !blank {
            return Err(invalid(format!(
                "Unmapped native character {}",
                ch.char_idx
            )));
        }
        previous = target;
    }
    Ok(chars)
}
/// 原生图像的边界按单位矩形计算，其他对象读取绘制范围并截至实际裁剪。
fn describe(node: &PageNode<'_, '_>, g: PageGeometry) -> (i32, Option<Box4>) {
    let kind = match node.kind() {
        NodeKind::Text => 1,
        NodeKind::Path => 2,
        NodeKind::Image => 3,
        NodeKind::Shading => 4,
        NodeKind::Form => 5,
        NodeKind::Unknown => 0,
    };
    let rect = if kind == 3 {
        objects::image_region(node, g)
    } else {
        node.bounds()
            .and_then(|v| objects::clipped(objects::mapped(v, node.parent, g), node.clip, g))
    };
    (kind, rect)
}
/// 原生标记定义按序号复用，子对象只追加父栈尚未包含的定义。
fn stack(
    parent: Option<&MarkedObject>,
    ids: &[usize],
    defs: &[raw::marked_content::Mark],
    occurrence: &[usize],
) -> Vec<Arc<ContentMark>> {
    let mut stack = parent.map(|p| p.marks.clone()).unwrap_or_default();
    let inherited = stack.len();
    for &id in ids {
        let (name, n, actual, lang, kind, subtype, seq) = &defs[id];
        if stack[..inherited].iter().any(|m| m.6 == *seq) {
            continue;
        }
        stack.push(Arc::new(ContentMark(
            name.clone(),
            *n,
            property(actual),
            property(lang),
            property(kind),
            property(subtype),
            *seq,
            occurrence.to_owned(),
        )));
    }
    stack
}
/// 遍历借用期内的所有对象，并在关闭原生页之前生成完整的独立结果。
pub fn read_marked_page(document: &PdfDocument, page_index: usize) -> Result<MarkedPage> {
    let page = document.page(page_index).map_err(read_error)?;
    let src = document
        .reader()
        .ok_or_else(|| invalid("Original PDF page object unavailable"))?;
    let source = src
        .page_dictionary(page_index)
        .ok_or_else(|| invalid("Original PDF page object unavailable"))?;
    let doc = &src.doc;
    let nodes = page.inner.page_nodes(MAX_DEPTH).map_err(read_error)?;
    if nodes.len() > MAX_NODES {
        return Err(invalid("PDF marked-content object limit exceeded"));
    }
    let mut streams = HashMap::new();
    if nodes.iter().any(|n| n.kind() == NodeKind::Form)
        && let Some(Object::Dictionary(resources)) = entry(doc, &source, b"Resources")
    {
        let data = doc
            .get_page_content_with_limit(src.page_ids[page_index], MAX_CONTENT)
            .map_err(|e| invalid(e.to_string()))?;
        walk_forms(
            doc,
            resources,
            &data,
            &[],
            &mut HashSet::new(),
            &mut streams,
        )?;
    }
    let (defs, marks) = page.inner.marked_content(&nodes).map_err(read_error)?;
    let geometry = page.get_chars_with_geometry(false)?;
    let owners = page.inner.char_node_ids(&nodes).map_err(read_error)?;
    let chars = assign(&geometry, &owners, nodes.len())?;
    let mut objects: Vec<MarkedObject> = Vec::with_capacity(nodes.len());
    let mut inside: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut counts: HashMap<Option<usize>, usize> = HashMap::new();
    let mut path_count = 0;
    for (index, ((n, (mut mcid, ids)), chars)) in nodes.iter().zip(marks).zip(chars).enumerate() {
        let parent = n.parent_id.map(|i| &objects[i]);
        let occurrence = n.parent_id.map(|p| inside[&p].clone()).unwrap_or_default();
        let (kind, bbox) = describe(n, page.geometry);
        if kind == 5 {
            if n.depth + 1 >= MAX_DEPTH {
                return Err(invalid("PDF marked-content Form depth exceeded"));
            }
            let i = counts.entry(n.parent_id).or_default();
            let mut nested = occurrence.clone();
            nested.push(*i);
            *i += 1;
            inside.insert(index, nested);
        }
        let path_index = (kind == 2).then_some(path_count);
        path_count += usize::from(kind == 2);
        let marks = stack(parent, &ids, &defs, &occurrence);
        let mut stream = streams
            .get(&occurrence)
            .cloned()
            .unwrap_or_else(|| format!("page:{page_index}"));
        if mcid < 0
            && let Some(p) = parent.filter(|p| p.mcid >= 0)
        {
            mcid = p.mcid;
            stream = p.stream.clone();
        }
        let mark = marks.iter().find(|m| m.0 == "Artifact");
        let artifact = mark.is_some() || parent.is_some_and(|p| p.artifact);
        let artifact_subtype = mark.and_then(|m| m.5.clone());
        let raw_indices = chars.iter().flat_map(indices).copied().collect();
        objects.push(MarkedObject {
            index,
            kind,
            stream,
            occurrence,
            mcid,
            bbox,
            chars,
            raw_indices,
            path_index,
            artifact,
            artifact_subtype,
            marks,
        });
    }
    let annotations = annotations(doc, &source, page.geometry);
    Ok(MarkedPage {
        page_index,
        size: page.size(),
        objects,
        geometry,
        annotations,
        available: true,
    })
}
mod visibility;
pub use visibility::{MarkedVisualOptions, render_marked_visuals, visible_callout_underlay};
