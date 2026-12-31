//! DOCX 与 WPS OOXML 的原生 SDK 入口。每次调用独立打开包和编号状态。
use crate::{
    opc::{self, Element, MAX_PART, Part, Types},
    rich::{self, Segment},
    word_notes::{Comment, Marker, Notes},
    *,
};
use docvortex_common::content::spans::*;
use docvortex_formats::limit;
use docvortex_schema::{FormatException, InlineStyle as S};
use numbering::{Numbering, Stack};
use regex::Regex;
use roxmltree::{Node, NodeId};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};
use styles::{Paragraph, Styles};
mod fields;
mod notes;
mod numbering;
mod paragraph;
mod resources;
mod styles;
mod tables;

#[derive(Clone, Copy, Default)]
pub struct DocxModel;
struct State<'a, 'i> {
    pkg: &'a Package<'i>,
    endnote: usize,
    table_headings: HashMap<String, String>,
    types: Types,
    styles: Styles,
    numbering: Numbering,
    anchors: fields::Anchors,
    pages: Vec<Vec<Value>>,
    list: Stack,
    index: Stack,
    base: Option<i64>,
    notes: Notes,
    markers: HashMap<NodeId, Marker>,
    resources: resources::Resources,
}
impl DocxModel {
    /// 读取原始模型页。所有输入、暂存资源与关系表都由当前调用持有。
    pub fn predict(&self, data: &[u8]) -> Result<RawPages> {
        let pkg = Package::probe(data)?.ok_or_else(|| {
            DocumentError::format(FormatException::NotZipFile, "File is not a zip file")
        })?;
        pkg.validate_ooxml()?;
        let main = opc::main_part(&pkg, FileSuffix::Docx)?;
        let part = Part::load(&pkg, &main, true)?;
        let xml = pkg.xml(&main, MAX_PART)?;
        let doc = opc::parse(&xml)?;
        let body = doc
            .root_element()
            .child("body")
            .ok_or_else(|| invalid("Missing Word document body"))?;
        let styles = Styles::read(&part.related(&pkg, "styles")?)?;
        let mut numbering = Numbering::read(&part.related(&pkg, "numbering")?)?;
        numbering.detect(body, &styles);
        let (notes, markers) = notes::read(body, &part, &pkg);
        let mut state = State {
            pkg: &pkg,
            endnote: 0,
            table_headings: tables::heading_map(&pkg),
            types: Types::load(&pkg)?,
            styles,
            numbering,
            anchors: fields::Anchors::read(body),
            pages: vec![vec![]],
            list: Stack::default(),
            index: Stack::default(),
            base: None,
            notes,
            markers,
            resources: Default::default(),
        };
        state.walk(body, &part)?;
        state.margins(body, &part)?;
        state.notes.append(&mut state.pages);
        raw_pages(state.pages)
    }
}
impl State<'_, '_> {
    /// 只有主文档节点的 ID 才能匹配预先定位好的批注引用。
    fn marker(&self, n: Node<'_, '_>, part: &Part) -> Option<&Marker> {
        if part.main {
            self.markers.get(&n.id())
        } else {
            None
        }
    }
    /// 输出始终至少有一页。
    fn page(&mut self) -> &mut Vec<Value> {
        self.pages.last_mut().unwrap()
    }
    /// 下一页的列表和目录使用新的层级栈，编号计数器继续保留。
    fn new_page(&mut self) {
        self.pages.push(vec![]);
        self.list = Stack::default();
        self.index = Stack::default();
        self.base = None;
    }
    /// 处理图表、文本框以及正文中的锚定图片和行内图片。
    fn walk(&mut self, body: Node<'_, '_>, part: &Part) -> Result<()> {
        let mut table_index = 0;
        for n in body.children().filter(Node::is_element) {
            let refs = n
                .descendants()
                .filter(|v| resources::picture(*v))
                .collect::<Vec<_>>();
            for drawing in n.descendants().filter(|v| v.name() == "drawing") {
                if let Some(c) = drawing.find("chart") {
                    let chart = part.chart(self.pkg, opc::relation_id(c).unwrap_or(""))?;
                    self.page().push(json!({"type":"chart","content":chart}));
                }
            }
            self.textboxes(n, part)?;
            if n.name() == "tbl" {
                self.list = Stack::default();
                let skip = table_index == 0 && limit("docx.fallback.first_table", 1) == 0;
                table_index += 1;
                if !skip {
                    match self.table(n, part, 0) {
                        Ok(s) if !s.is_empty() => {
                            self.page().push(json!({"type":"table","content":s}))
                        }
                        Err(e) if e.kind == docvortex_schema::ErrorKind::ResourceLimit => {
                            return Err(e);
                        }
                        _ => (),
                    }
                }
            } else if !refs.is_empty() {
                let anchored = n.name() == "p" && n.find("anchor").is_some();
                if anchored {
                    self.paragraph(n, part)?
                }
                self.pictures(&refs, part)?;
                if !anchored && n.name() == "p" {
                    self.paragraph(n, part)?
                }
            } else if n.name() == "sdt" {
                self.control(n, part)?
            } else if n.name() == "p" {
                self.paragraph(n, part)?
            }
        }
        Ok(())
    }
    /// 兼容分支经常同时包含两份文本框，按同一容器内的段落位置去重。
    fn textboxes(&mut self, n: Node<'_, '_>, part: &Part) -> Result<()> {
        let mut seen = HashSet::new();
        let mut processed = HashSet::new();
        let mut offsets = HashMap::new();
        for container in n
            .descendants()
            .filter(|v| matches!(v.name(), "txbxContent" | "textbox"))
        {
            let mut paras = vec![];
            for p in container
                .descendants()
                .filter(|v| v.name() == "p" && processed.insert(v.id()))
            {
                let index = offsets.entry(p.parent().unwrap().id()).or_insert(0usize);
                paras.push((*index, p));
                *index += 1;
            }
            paras.sort_by_key(|v| v.0);
            for (pos, p) in paras {
                if seen.insert((fields::raw(p), pos)) {
                    self.paragraph(p, part)?
                }
            }
        }
        if seen.is_empty() && matches!(n.name(), "drawing" | "pict") && n.find("txBody").is_some() {
            let s = n
                .descendants()
                .filter(|v| v.name() == "t")
                .filter_map(|v| v.text())
                .collect::<Vec<_>>()
                .join(" ");
            if !s.trim().is_empty() {
                self.page()
                    .push(json!({"type":"text","content":text_spans(s.trim(),&[])}))
            }
        }
        Ok(())
    }
    /// 从指定页眉或页脚部件独立解析链接、公式和正文。
    fn margin_text(&mut self, path: &str) -> Result<Vec<Value>> {
        let part = Part::load(self.pkg, path, false)?;
        let xml = self.pkg.xml(path, MAX_PART)?;
        let doc = opc::parse(&xml)?;
        let mut out = vec![];
        for p in doc.root_element().children().filter(|v| v.name() == "p") {
            let t = self.read_text(p, &part)?;
            let spans = t.content(None, false)?;
            if spans.is_empty() {
                continue;
            }
            if !out.is_empty() {
                append_text_span(&mut out, " ", &[])
            }
            extend_inline_spans(&mut out, spans)
        }
        Ok(out)
    }
    /// 逐节迭代继承页眉和页脚，不递归访问前节；第一、奇偶、普通变体独立缓存。
    fn margins(&mut self, body: Node<'_, '_>, part: &Part) -> Result<()> {
        #[cfg(feature = "validation")]
        if limit("docx.lifecycle.add_header_footer", 1) == 0 {
            return Err(DocumentError::format(
                FormatException::RuntimeError,
                "injected lifecycle failure",
            ));
        }
        let settings = part.related(self.pkg, "settings")?;
        let even = opc::parse(&settings).ok().is_some_and(|d| {
            d.root_element()
                .child("evenAndOddHeaders")
                .is_some_and(styles::enabled)
        });
        let mut index = 0;
        let mut definitions = [[None; 3]; 2];
        let mut cache = HashMap::<&str, (Vec<Value>, String)>::new();
        for section in body.descendants().filter(|n| n.name() == "sectPr") {
            let valid = section.parent() == Some(body)
                || section.parent().is_some_and(|x| {
                    x.name() == "pPr"
                        && x.parent()
                            .is_some_and(|p| p.name() == "p" && p.parent() == Some(body))
                });
            let enabled = [
                true,
                even,
                section.child("titlePg").is_some_and(styles::enabled),
            ];
            for (kind, defs) in ["header", "footer"].into_iter().zip(&mut definitions) {
                let tag = format!("{kind}Reference");
                let mut seen = HashSet::new();
                for (i, variant) in ["default", "even", "first"].into_iter().enumerate() {
                    if let Some(r) = section
                        .children()
                        .find(|n| n.name() == tag && n.attr_s("type") == variant)
                    {
                        defs[i] = opc::relation_id(r)
                            .and_then(|id| part.path(id))
                            .filter(|s| self.pkg.contains(s));
                    }
                    let Some(path) =
                        defs[i].filter(|_| valid && enabled[i] && index < self.pages.len())
                    else {
                        continue;
                    };
                    if let std::collections::hash_map::Entry::Vacant(slot) = cache.entry(path) {
                        let spans = self.margin_text(path)?;
                        let text = inline_span_plain_text(&spans);
                        slot.insert((spans, text));
                    }
                    let (spans, text) = &cache[path];
                    if !spans.is_empty()
                        && !text.chars().all(char::is_numeric)
                        && seen.insert(text.clone())
                    {
                        self.pages[index].push(json!({"type":kind,"content":spans}))
                    }
                }
            }
            index += usize::from(valid)
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
