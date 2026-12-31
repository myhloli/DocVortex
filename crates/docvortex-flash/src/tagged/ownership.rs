//! 语义节点只在整个子树成功后登记归属；局部失败的替代文字、标点和释放记录不得污染兄弟节点。
use super::*;

impl Assembler<'_> {
    /// 试读一个语义节点并在成功后接收其原字、替代文字组和推迟处理的标点。
    fn accept(&mut self, n: &Node) -> R<Blocks> {
        let m = self.objects(n)?;
        if m.iter()
            .any(|v| self.claimed.contains(&v.index) || self.released_flat.contains(&v.index))
        {
            return Err(format!("Content already owned before {}", n.identity));
        }
        if let Some((blocks, ids)) = self.linked(n, &m)? {
            self.claimed.extend(&ids);
            self.released_link.extend(
                m.iter()
                    .filter(|o| !ids.contains(&o.index))
                    .map(|o| o.index),
            );
            return Ok(blocks);
        }
        let blocks = self.emit(n)?;
        self.released_flat.extend(&self.pending.flattened);
        self.diagnostics.append(&mut self.pending.diagnostics);
        let kept = m
            .into_iter()
            .filter(|o| !self.pending.flattened.contains(&o.index))
            .collect::<Vec<_>>();
        if !blocks.is_empty()
            || n.actual_text.as_deref() == Some("")
            || kept
                .iter()
                .all(|v| self.pending.actual_members.contains(&v.index))
        {
            self.claimed.extend(&self.pending.punctuation);
            self.claimed.extend(kept.iter().map(|v| v.index));
            self.actual.extend(self.pending.actual_groups.drain());
            if self.layout && blocks.is_empty() {
                self.suppressed
                    .extend(kept.iter().flat_map(|o| o.chars.iter().map(|c| c.char_idx)))
            }
        }
        Ok(blocks)
    }
    /// 容器只遍历直接子树。工件保留占用但不生成正文，结构错误精确定位到页和节点。
    fn visit(&mut self, n: &Node) -> Blocks {
        if n.role == "Artifact" {
            if let Ok(m) = self.objects(n) {
                self.claimed.extend(m.iter().map(|o| o.index))
            }
            return vec![];
        }
        if !matches!(
            n.role.as_str(),
            "P" | "Span"
                | "H"
                | "Title"
                | "Caption"
                | "Note"
                | "FENote"
                | "Code"
                | "BibEntry"
                | "Link"
                | "Quote"
                | "BlockQuote"
                | "Aside"
                | "TOCI"
                | "L"
                | "Table"
                | "Figure"
                | "Formula"
                | "TOC"
                | "Index"
        ) && !heading(&n.role)
        {
            return self.siblings(n.children.iter().map(|v| match v {
                Child::Node(n) => Some(&**n),
                Child::Content(_) => None,
            }));
        }
        let result = self.accept(n);
        self.pending = Pending::default();
        match result {
            Ok(v) => v,
            Err(e) => {
                self.diagnostics.push(Diagnostic::new(
                    "pdf_structure_fallback",
                    format!("node={}: {e}", n.identity),
                    Some(self.page.page_index),
                ));
                vec![]
            }
        }
    }
    /// 兄弟节点中的非语义引用会中断段尾拼接，且一次拼接后不再级联。
    pub(super) fn siblings<'n>(&mut self, nodes: impl Iterator<Item = Option<&'n Node>>) -> Blocks {
        let mut output = vec![];
        let mut previous = None;
        for node in nodes {
            let Some(n) = node else {
                previous = None;
                continue;
            };
            let blocks = self.visit(n);
            let paragraph = n.raw_role == "P"
                && n.role == "P"
                && self.pages.get(&n.identity).is_some_and(|v| v.len() == 1)
                && blocks.len() == 1
                && blocks[0]["type"] == "text"
                && blocks[0][KEY]["node_id"] == n.identity;
            if paragraph
                && let Some(prev) = previous
                && let Some(last) = output.last_mut()
                && self.join(prev, last, n, &blocks[0])
            {
                previous = None;
                continue;
            }
            output.extend(blocks);
            previous = paragraph.then_some(n)
        }
        output
    }
}
/// 未声明 PDF/UA、无大纲且正文跨越一页以上回跳时，整树退回原生几何顺序。
fn conflict(tree: &PdfStructure, pages: &Pages) -> Option<usize> {
    if tree.declared_ua.as_ref().is_some_and(|v| !v.is_empty())
        || tree
            .nodes()
            .any(|v| matches!(v.role.as_str(), "H" | "Title") || heading(&v.role))
    {
        return None;
    }
    let mut furthest = 0;
    for v in tree.nodes().filter(|v| v.role == "P") {
        let ids = &pages[&v.identity];
        if ids.len() != 1 {
            continue;
        }
        let i = *ids.first()?;
        if furthest > i + 1 {
            return Some(i);
        }
        furthest = furthest.max(i)
    }
    None
}
/// 只合并同一直接父节点下的独立 Figure。已被引用的图、带嵌套语义或跨页的图不参与。
fn siblings(tree: &PdfStructure, pages: &Pages, alt: bool) -> BTreeMap<String, String> {
    let refs = tree
        .nodes()
        .flat_map(|n| &n.references)
        .collect::<HashSet<_>>();
    let mut groups = BTreeMap::new();
    for parent in tree.nodes().filter(|n| {
        !matches!(
            n.role.as_str(),
            "Link" | "Figure" | "Table" | "Formula" | "Caption"
        )
    }) {
        let ids = parent
            .nodes()
            .filter(|n| {
                n.role == "Figure"
                    && n.valid
                    && n.actual_text.as_deref().is_none_or(str::is_empty)
                    && n.references.is_empty()
                    && !refs.contains(&n.identity)
                    && (alt || n.alt.as_deref().is_none_or(str::is_empty))
                    && pages[&n.identity].len() == 1
                    && n.children
                        .iter()
                        .all(|c| matches!(c,Child::Content(v) if v.object_id.is_none()))
            })
            .map(|n| n.identity.clone())
            .collect::<Vec<_>>();
        if ids.len() > 1 {
            groups.extend(ids.into_iter().map(|id| (id, parent.identity.clone())))
        }
    }
    groups
}

/// 可重复使用的标记分析计划。选页索引使用原件页号，已认领集合与页面位置一一对应。
pub struct TaggedAnalysis<'a> {
    pub(super) document: &'a PdfDocument,
    pub(super) structure: PdfStructure,
    pub(super) pages: Vec<MarkedPage>,
    pub(super) blocks: Vec<Blocks>,
    pub(super) claimed: Vec<Indices>,
    pub diagnostics: Vec<Diagnostic>,
    pub(super) trusted_order: bool,
    pub(super) orphan_caption_roles: BTreeMap<String, String>,
    pub(super) released_link_text: BTreeMap<usize, Indices>,
    pub(super) released_flattened_text: BTreeMap<usize, Indices>,
    pub(super) frame_parents: BTreeMap<String, String>,
    pub(super) raster_sibling_parents: BTreeMap<String, String>,
    pub(super) layout: bool,
    pub(super) layout_body_glyphs: BTreeMap<usize, Vec<[usize; 2]>>,
    pub(super) suppressed_layout_glyphs: BTreeMap<usize, Vec<[usize; 2]>>,
    pub(super) order_repairs: Vec<Value>,
}
impl TaggedAnalysis<'_> {
    /// 每个可见文本、位图和路径必须有对应归属，明确释放的文本另行送回布局引擎。
    pub fn complete(&self) -> bool {
        self.trusted_order
            && !self.structure.roots.is_empty()
            && self.pages.iter().zip(&self.claimed).all(|(p, m)| {
                p.available
                    && p.objects.iter().all(|o| {
                        o.artifact
                            || m.contains(&o.index)
                            || self
                                .released_link_text
                                .get(&p.page_index)
                                .is_some_and(|s| s.contains(&o.index))
                            || self
                                .released_flattened_text
                                .get(&p.page_index)
                                .is_some_and(|s| s.contains(&o.index))
                            || (!matches!(o.kind, 2 | 3) && !o.chars.iter().any(visible))
                    })
            })
    }
    /// 结构扩展严格限定选中页面，不向部分选中的节点泄露未选页的替代文字和属性。
    pub fn extension(&self) -> Value {
        let links = self
            .blocks
            .iter()
            .flatten()
            .filter_map(|v| Some((v[KEY]["node_id"].as_str()?, v[KEY]["link_target"].as_str()?)))
            .collect::<HashMap<_, _>>();
        let selected = self.pages.iter().map(|v| v.page_index).collect::<Indices>();
        let pages = self.structure.page_membership();
        let included = |n: &Node| !pages[&n.identity].is_disjoint(&selected);
        let mut nodes = serde_json::Map::new();
        for n in self.structure.nodes().filter(|n| included(n)) {
            let partial = !pages[&n.identity].is_subset(&selected);
            let mut v = json!({"role":n.role,"raw_role":n.raw_role,"order":n.order,"page_idx":n.page_index});
            if partial {
                v["partial_selection"] = true.into()
            }
            v["children"]=n.children.iter().filter_map(|c|match c{
                Child::Node(child)if included(child)=>Some(json!({"node_id":child.identity})),
                Child::Content(c)if c.page_index.is_some_and(|v|selected.contains(&v))=>Some(json!({"page_idx":c.page_index,"stream":c.stream,"mcid":c.mcid,"object_id":c.object_id})),
                _=>None,
            }).collect();
            for (k, s) in [
                ("language", &n.language),
                ("alt", &n.alt),
                ("actual_text", &n.actual_text),
                ("namespace", &n.namespace),
            ] {
                if let Some(s) = s
                    && !(partial && matches!(k, "alt" | "actual_text"))
                {
                    v[k] = s.clone().into()
                }
            }
            if !n.attributes.is_empty() && !partial {
                v["attributes"] = Value::Object(n.attributes.clone())
            }
            v["references"] = json!(n.references);
            if let Some(s) = links.get(n.identity.as_str()) {
                v["link_target"] = (*s).into()
            }
            if heading(&n.role) {
                v["heading_level"] = n.role[1..].parse::<usize>().unwrap_or(usize::MAX).into()
            } else if n.role == "H" {
                v["heading_level"] = n.heading_depth.max(1).into()
            }
            nodes.insert(n.identity.clone(), v);
        }
        let members=self.pages.iter().zip(&self.claimed).map(|(p,claimed)|{
            let v=p.objects.iter().filter(|o|claimed.contains(&o.index)).map(|o|json!({"object_index":o.index,"stream":o.stream,"mcid":o.mcid,"form_instance":o.occurrence,
              "char_ranges":ranges(o.raw_indices.iter().copied()),"language":o.marks.iter().rev().find_map(|m|m.3.as_ref()),"actual_text":o.marks.iter().find_map(|m|m.2.as_ref())})).collect::<Vec<_>>();
            (p.page_index.to_string(),Value::Array(v))
        }).collect::<serde_json::Map<_,_>>();
        let mut payload = json!({"version":1,"used":self.blocks.iter().any(|b|!b.is_empty()),"declared_ua":self.structure.declared_ua,"nodes":nodes,"pages":self.pages.iter().map(|p|p.page_index).collect::<Vec<_>>(),"members":members});
        if !self.order_repairs.is_empty() {
            payload["order_repairs"] = json!(self.order_repairs)
        }
        payload
    }
}
/// 从不可变原件上按选页建立分析计划，保留独立图框、链接和明确未能解析的节点信息。
pub fn prepare_tagged_analysis<'a>(
    doc: &'a PdfDocument,
    indices: Option<&[usize]>,
    layout: bool,
) -> Result<Option<TaggedAnalysis<'a>>> {
    let Some(tree) = read_pdf_structure(doc) else {
        return Ok(None);
    };
    let pages = tree.page_membership();
    let roles = tree
        .nodes()
        .map(|n| (n.identity.clone(), n.role.clone()))
        .collect::<HashMap<_, _>>();
    let conflict = conflict(&tree, &pages);
    let trusted = conflict.is_none() && !tree.roots.is_empty();
    let mut plan = TaggedAnalysis {
        document: doc,
        diagnostics: tree.diagnostics.clone(),
        structure: tree,
        blocks: vec![],
        pages: vec![],
        claimed: vec![],
        trusted_order: trusted,
        orphan_caption_roles: BTreeMap::new(),
        released_link_text: BTreeMap::new(),
        released_flattened_text: BTreeMap::new(),
        frame_parents: BTreeMap::new(),
        raster_sibling_parents: BTreeMap::new(),
        layout,
        layout_body_glyphs: BTreeMap::new(),
        suppressed_layout_glyphs: BTreeMap::new(),
        order_repairs: vec![],
    };
    if let Some(i) = conflict {
        plan.diagnostics.push(Diagnostic::new("pdf_structure_order_conflict","Unverified tag tree returns to earlier body pages after later-page prose; using native layout",Some(i)))
    }
    let indices = indices.map_or_else(
        || (0..doc.page_count()).collect::<Vec<_>>(),
        <[usize]>::to_vec,
    );
    for (pos, i) in indices.into_iter().enumerate() {
        let unavailable = || -> Result<_> {
            Ok(MarkedPage {
                page_index: i,
                size: doc.page_size(i).map_err(|e| invalid(e.to_string()))?,
                objects: vec![],
                geometry: PdfPageTextGeometry::default(),
                annotations: BTreeMap::new(),
                available: false,
            })
        };
        if !trusted {
            plan.pages.push(unavailable()?);
            plan.blocks.push(vec![]);
            plan.claimed.push(Indices::new());
            continue;
        }
        let page = match read_marked_page(doc, i) {
            Ok(v) => v,
            Err(e) => {
                plan.diagnostics.push(Diagnostic::new(
                    "pdf_structure_fallback",
                    format!("Cannot link page content: {e}"),
                    Some(i),
                ));
                unavailable()?
            }
        };
        let mut a = Assembler::new(doc, &page, &roles, &pages, layout);
        let mut blocks = a.siblings(plan.structure.roots.iter().map(Some));
        a.notes(&mut blocks).map_err(invalid)?;
        plan.blocks.push(blocks);
        plan.claimed.push(a.claimed);
        plan.diagnostics.extend(a.diagnostics);
        if !a.released_flat.is_empty() {
            plan.released_flattened_text.insert(i, a.released_flat);
        }
        if !a.released_link.is_empty() {
            plan.released_link_text.insert(i, a.released_link);
        }
        if layout {
            plan.layout_body_glyphs.insert(pos, ranges(a.body));
            plan.suppressed_layout_glyphs
                .insert(pos, ranges(a.suppressed));
        }
        plan.pages.push(page)
    }
    if trusted {
        plan.orphan_caption_roles = plan
            .structure
            .nodes()
            .filter(|n| {
                matches!(n.role.as_str(), "P" | "Caption")
                    && n.references.is_empty()
                    && pages[&n.identity].len() == 1
            })
            .map(|n| (n.identity.clone(), n.role.clone()))
            .collect();
        plan.frame_parents = siblings(&plan.structure, &pages, false);
        plan.raster_sibling_parents = siblings(&plan.structure, &pages, true);
    }
    Ok(Some(plan))
}

impl<'a> TaggedAnalysis<'a> {
    /// 结构成员和释放的残余内容都必须在持有原始对象编号的文档中读取。
    pub(crate) fn source_document(&self) -> &'a PdfDocument {
        self.document
    }
}
