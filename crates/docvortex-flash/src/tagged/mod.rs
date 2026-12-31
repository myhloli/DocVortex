//! 可信 PDF 结构的原生语义重建。按逻辑节点声明原件中的图元归属，局部不可信的子树交回页面布局。
use super::*;
use docvortex_common::{
    assets::escape_html,
    content::{
        spans::*,
        text::{merge_text_line_contents, resolve_text_line_boundary, split_lines},
    },
};
use docvortex_pdf::{
    MarkedObject as Object, MarkedPage, PdfDocument, PdfPageVectorGeometry, PdfStructure,
    read_marked_page, read_pdf_structure,
    structure::{ContentReference, StructureChild as Child, StructureNode as Node},
};
use docvortex_schema::{Diagnostic, InlineStyle, RawBlock};
use serde_json::{Value, json};
use std::{cell::OnceCell, collections::BTreeSet};
use ucd::is_space;
mod text;
use text::*;

type R<T> = std::result::Result<T, String>;
type Members<'a> = Vec<&'a Object>;
type Group = (usize, Vec<usize>);
type Indices = BTreeSet<usize>;
type Pages = BTreeMap<String, Indices>;
type Spans = Vec<Value>;
type Blocks = Vec<Value>;
const KEY: &str = "_pdf_structure";

/// 取原始行内文本，非字符串属性按缺失值处理。
fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
/// 取节点数组，允许未知子类型保留空数组。
fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
/// 读取标准四元框，几何判定另行决定是否接受退化框。
fn bbox(v: &Value) -> Option<Box4> {
    Some([
        v[0].as_f64()?,
        v[1].as_f64()?,
        v[2].as_f64()?,
        v[3].as_f64()?,
    ])
}
/// 常见 PDF 属性按其实际值解释，空字典和空数组不表示启用。
fn truth(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::Number(n) => n.as_f64() != Some(0.),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(m) => !m.is_empty(),
    }
}
/// 字符有效墨迹框优先，缺失时继承基础框。
fn ink(c: &Char) -> Box4 {
    c.tight_bbox.flatten().unwrap_or(c.bbox.0)
}
/// 判断字符能否作为物理文字成员，保留实际标点。
fn visible(c: &Char) -> bool {
    !c.text.trim_matches(is_space).is_empty()
}
/// 合并有面积、非反向、有限的成员外接框。
fn bounds(members: &[&Object]) -> Option<Box4> {
    members
        .iter()
        .filter_map(|v| geo::normalize(v.bbox, true))
        .reduce(geo::union_pair)
}
/// 从物理点坐标映射到单位页并裁剪，丢弃裁剪后退化的框。
fn normalized(b: Box4, size: Size) -> Option<Box4> {
    let out = std::array::from_fn(|i| (b[i] / size[i % 2]).clamp(0., 1.));
    geo::normalize(Some(out), true)
}
/// 结构树的标题级别为任意正整数，不接受前导零。
fn heading(s: &str) -> bool {
    s.strip_prefix('H').is_some_and(|n| {
        !n.is_empty() && !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit())
    })
}
/// 合并相邻原始编号为右开区间，便于诊断和结构扩展共用。
pub(crate) fn ranges(indices: impl IntoIterator<Item = usize>) -> Vec<[usize; 2]> {
    let mut out: Vec<[usize; 2]> = Vec::new();
    for i in indices.into_iter().collect::<Indices>() {
        if let Some(last) = out.last_mut()
            && last[1] == i
        {
            last[1] += 1
        } else {
            out.push([i, i + 1])
        }
    }
    out
}
/// 仅为开启版面诊断的块登记可见原字，实际协议输出前统一移除。
pub(crate) fn retain(block: &mut Value, chars: impl Iterator<Item = usize>) {
    let v = ranges(chars);
    if !v.is_empty() {
        block["_layout_glyph_ranges"] = json!(v)
    }
}
/// 过滤合成空白、控制符和系统内部的无效索引。
pub(crate) fn glyph(c: &Char) -> Option<usize> {
    (c.is_generated != Some(true)
        && visible(c)
        && c.text.chars().all(ucd::is_printable)
        && c.char_idx < (u32::MAX as usize))
        .then_some(c.char_idx)
}

#[derive(Default)]
struct Pending {
    flattened: Indices,
    diagnostics: Vec<Diagnostic>,
    actual_groups: HashSet<Group>,
    actual_members: Indices,
    punctuation: Indices,
}

struct Assembler<'a> {
    document: &'a PdfDocument,
    page: &'a MarkedPage,
    vectors: OnceCell<PdfPageVectorGeometry>,
    layout: bool,
    suppressed: Indices,
    body: Indices,
    diagnostics: Vec<Diagnostic>,
    members: HashMap<String, Members<'a>>,
    claimed: Indices,
    released_link: Indices,
    released_flat: Indices,
    roles: &'a HashMap<String, String>,
    pages: &'a Pages,
    formulas: HashMap<String, Option<String>>,
    actual: HashSet<Group>,
    pending: Pending,
    spaces: HashSet<usize>,
    trailing: HashMap<usize, &'a Object>,
    refs: HashMap<(&'a str, i64), Members<'a>>,
}
impl<'a> Assembler<'a> {
    /// 每页复用字符间距、标记流索引和同一绘制实例内的句末标点关联。
    fn new(
        document: &'a PdfDocument,
        page: &'a MarkedPage,
        roles: &'a HashMap<String, String>,
        pages: &'a Pages,
        layout: bool,
    ) -> Self {
        let g = &page.geometry;
        let chars = &g.chars;
        let spaces = chars
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                (c.is_generated == Some(true)
                    && i > 0
                    && i + 1 < chars.len()
                    && (is_generated_cjk_space(&chars[i - 1], c, &chars[i + 1], Some(g))
                        || is_ligature_expansion_space(chars, i, Some(g))))
                .then_some(c.char_idx)
            })
            .collect();
        let trailing = page
            .objects
            .windows(2)
            .filter(|p| p[1].mcid == -1 && p[0].mcid >= 0 && trailing(&p[0], &p[1]))
            .map(|p| (p[0].index, &p[1]))
            .collect();
        let mut refs = HashMap::<_, Members>::new();
        for v in &page.objects {
            if v.mcid >= 0 && !v.artifact {
                refs.entry((v.stream.as_str(), v.mcid as i64))
                    .or_default()
                    .push(v);
            }
        }
        Self {
            document,
            page,
            vectors: OnceCell::new(),
            layout,
            suppressed: Indices::new(),
            body: Indices::new(),
            diagnostics: vec![],
            members: HashMap::new(),
            claimed: Indices::new(),
            released_link: Indices::new(),
            released_flat: Indices::new(),
            roles,
            pages,
            formulas: HashMap::new(),
            actual: HashSet::new(),
            pending: Pending::default(),
            spaces,
            trailing,
            refs,
        }
    }
    /// 内容引用按页、流、MCID 三元组解析，注释和其他页的引用由各自通道处理。
    fn referenced(&self, c: &ContentReference) -> Option<Members<'a>> {
        if c.page_index != Some(self.page.page_index) {
            return None;
        }
        Some(
            self.refs
                .get(&(c.stream.as_str(), c.mcid?))
                .cloned()
                .unwrap_or_default(),
        )
    }
    /// 按 K 数组的顺序读取后代成员，有重复或缺失内容时仅拒绝所属语义块。
    fn objects(&mut self, n: &Node) -> R<Members<'a>> {
        let id = &n.identity;
        if !n.valid {
            return Err(format!("Invalid structure node {id}"));
        }
        if self.pages.get(id).is_some_and(|p| p.len() > 1)
            && (n.actual_text.is_some() || n.role == "Formula")
        {
            return Err(format!(
                "Cross-page replacement cannot be projected for {id}"
            ));
        }
        if let Some(v) = self.members.get(id) {
            return Ok(v.clone());
        }
        let mut output = Vec::new();
        let mut seen = HashSet::new();
        for child in &n.children {
            let found = match child {
                Child::Node(v) => self.objects(v)?,
                Child::Content(c) => {
                    let Some(v) = self.referenced(c) else {
                        continue;
                    };
                    if v.is_empty() {
                        return Err(format!(
                            "Unresolved marked content {}/{}",
                            c.stream,
                            c.mcid.unwrap()
                        ));
                    }
                    v
                }
            };
            for obj in found {
                if !seen.insert(obj.index) {
                    return Err(format!("Repeated content member in {id}"));
                }
                output.push(obj)
            }
        }
        self.members.insert(id.clone(), output.clone());
        Ok(output)
    }
}
mod emit;
mod grid;
mod note;
mod ownership;
mod paragraph;
pub(crate) mod physical;
pub use ownership::{TaggedAnalysis, prepare_tagged_analysis};

#[cfg(feature = "validation")]
impl TaggedAnalysis<'_> {
    /// 差分用结构快照只含可无损持久化的状态，原始图元另由 PDF 层回放。
    pub fn state(&self) -> Value {
        let mut v = json!({"blocks":self.blocks,"claimed":self.claimed,"diagnostics":self.diagnostics,"trusted_order":self.trusted_order,
            "orphan_caption_roles":self.orphan_caption_roles,"released_link_text":self.released_link_text,"released_flattened_text":self.released_flattened_text,
            "frame_parents":self.frame_parents,"raster_sibling_parents":self.raster_sibling_parents,"order_repairs":self.order_repairs,"complete":self.complete()});
        if self.layout {
            v["layout_body_glyphs"] = json!(self.layout_body_glyphs);
            v["suppressed_layout_glyphs"] = json!(self.suppressed_layout_glyphs);
        }
        v
    }
}

type Roles = BTreeMap<String, String>;
/// 标记来源可包含未经解释的附加信息，归属只按节点身份匹配。
fn node(v: &Value) -> &str {
    string(&v[KEY]["node_id"])
}
/// 明确的父图关系优先于版面推断的结果。
fn parent(v: &Value) -> &str {
    let p = string(&v[KEY]["visual_parent"]);
    if p.is_empty() {
        string(&v[KEY]["inferred_visual_parent"])
    } else {
        p
    }
}
/// 用于比较位置的单位页框，缺框的处理由排序入口负责。
fn rect(v: &Value) -> Box4 {
    bbox(&v["bbox"]).unwrap_or_default()
}
/// 将四元组还原为物理点坐标。
fn points(b: Box4, size: Size) -> Box4 {
    std::array::from_fn(|i| b[i] * size[i % 2])
}
/// 对纯字符串和行内载荷使用统一的可见文本接口。
fn plain(v: &Value) -> std::borrow::Cow<'_, str> {
    v["content"]
        .as_str()
        .map(std::borrow::Cow::Borrowed)
        .unwrap_or_else(|| std::borrow::Cow::Owned(inline_span_plain_text(array(&v["content"]))))
}
/// 用较小水平跨度归一化。
fn overlap_x(a: Box4, b: Box4) -> f64 {
    geo::axis_overlap(a, b, 0, true)
}
/// 相同结构节点在页上拆成多个块时拒绝唯一父图推断。
fn counts(blocks: &[Value]) -> HashMap<&str, usize> {
    let mut counts = HashMap::new();
    for b in blocks {
        *counts.entry(node(b)).or_default() += 1
    }
    counts
}
mod captions;
pub(crate) mod order;

mod frames;
impl TaggedAnalysis<'_> {
    /// 完整标签且没有释放正文时可以完全绕过未标记布局分析。
    pub fn needs_residual(&self) -> bool {
        !self.complete()
            || !self.released_link_text.is_empty()
            || !self.released_flattened_text.is_empty()
    }
    /// 将独立提取的未认领块嵌入结构顺序，保留源身份并在原件上隔离绘制图形。
    pub fn assemble(&mut self, fallback: Vec<Vec<RawBlock>>) -> Result<Vec<Vec<RawBlock>>> {
        use docvortex_pdf::marked_content::{MarkedVisualOptions, render_marked_visuals};
        if fallback.len() != self.pages.len() {
            return Err(invalid(
                "Residual page count does not match tagged selection",
            ));
        }
        let marked = self
            .pages
            .iter()
            .map(|p| (p.page_index, p.size))
            .collect::<Vec<_>>();
        let mut result = self
            .blocks
            .iter()
            .zip(fallback)
            .zip(&self.pages)
            .map(|((trusted, rest), p)| {
                order::merge(
                    trusted.clone(),
                    rest.into_iter().map(Value::Object).collect(),
                    p.size,
                )
            })
            .collect::<Vec<_>>();
        self.order_repairs = order::prefer(
            &mut result,
            &marked,
            &self.orphan_caption_roles,
            Some(self.document),
            self.structure.declared_ua.is_some(),
        );
        let mut out = Vec::with_capacity(result.len());
        for (page, blocks) in self.pages.iter().zip(result) {
            let mut expanded = vec![];
            for mut b in blocks {
                if let Some(Value::Array(parts)) = b
                    .as_object_mut()
                    .and_then(|m| m.remove("_tagged_paragraph_parts"))
                {
                    expanded.extend(parts)
                } else {
                    expanded.push(b)
                }
            }
            if !self.orphan_caption_roles.is_empty() {
                captions::orphans(&mut expanded, &self.orphan_caption_roles)
            }
            if !self.frame_parents.is_empty() {
                frames::join(self.document, page, &mut expanded, &self.frame_parents)?
            }
            let mut blocks = expanded
                .into_iter()
                .filter_map(|v| {
                    if let Value::Object(m) = v {
                        Some(m)
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
            let options = MarkedVisualOptions {
                marked_page: Some(page),
                background_members: page
                    .objects
                    .iter()
                    .filter(|o| o.artifact && o.kind != 1)
                    .map(|o| o.index)
                    .collect(),
                frame_parents: self.frame_parents.clone(),
                raster_sibling_parents: self.raster_sibling_parents.clone(),
            };
            render_marked_visuals(self.document, page.page_index, &mut blocks, options)?;
            for b in &mut blocks {
                if b["type"] == "code" {
                    b.entry("guess_lang").or_insert_with(|| "txt".into());
                }
                if self.layout
                    && let Some(marker) = b.get(KEY)
                {
                    let ids = array(&marker["members"])
                        .iter()
                        .filter_map(|v| v.as_u64())
                        .filter_map(|i| page.objects.get(i as usize))
                        .filter(|o| !o.artifact)
                        .flat_map(|o| &o.chars)
                        .filter_map(glyph);
                    let ids = ranges(ids);
                    if !ids.is_empty() {
                        b.insert("_layout_glyph_ranges".into(), json!(ids));
                    }
                }
            }
            out.push(blocks)
        }
        Ok(out)
    }
}
mod layout;
mod residual;
