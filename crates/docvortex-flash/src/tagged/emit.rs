//! 标签角色与语义块映射；表格和插图中断列表，项目与标签分别保留。
use super::*;
use docvortex_schema::{LinkPolicy, sanitize_hyperlink_target};
type Linked = Option<(Blocks, Indices)>;

impl Assembler<'_> {
    /// 列表体仅展开一层，标签跟随对应项目，项目内的独立图表分隔前后两个列表。
    fn list(&mut self, n: &Node) -> R<Blocks> {
        let (mut blocks, mut items) = (vec![], vec![]);
        for item in n.nodes() {
            if item.role == "L" {
                items.extend(self.list(item)?);
                continue;
            }
            if item.role != "LI" {
                continue;
            }
            let m = self.objects(item)?;
            if m.is_empty() {
                continue;
            }
            let mut pending = vec![];
            for c in &item.children {
                if let Child::Node(v) = c
                    && v.role == "LBody"
                {
                    pending.extend(v.children.iter())
                } else {
                    pending.push(c)
                }
            }
            let mut spans = vec![];
            for child in pending {
                match child {
                    Child::Node(v) if matches!(v.role.as_str(), "Figure" | "Table" | "L") => {
                        if !spans.is_empty() {
                            items.push(self.block(item, "text", fold(&spans)?.into(), None, &m)?);
                            spans.clear()
                        }
                        if v.role == "L" {
                            items.extend(self.list(v)?)
                        } else {
                            if !items.is_empty() {
                                let objects = self.objects(n)?;
                                blocks.push(self.block(
                                    n,
                                    "list",
                                    std::mem::take(&mut items).into(),
                                    None,
                                    &objects,
                                )?);
                            }
                            blocks.extend(self.emit(v)?);
                        }
                    }
                    Child::Node(v) => {
                        let s = self.spans(v)?;
                        if !spans.is_empty()
                            && !s.is_empty()
                            && v.role != "Lbl"
                            && !inline_span_plain_text(&spans).ends_with([' ', '\n'])
                        {
                            append_text_span(&mut spans, " ", &[])
                        }
                        spans.extend(s)
                    }
                    Child::Content(c) => {
                        if let Some(objects) = self.referenced(c) {
                            spans.extend(self.object_spans(&objects, false))
                        }
                    }
                }
            }
            if !spans.is_empty() {
                items.push(self.block(item, "text", fold(&spans)?.into(), None, &m)?)
            }
        }
        if !items.is_empty() {
            let objects = self.objects(n)?;
            blocks.push(self.block(n, "list", items.into(), None, &objects)?)
        }
        Ok(blocks)
    }
    /// 优先服从显式的角色和视觉父节点。不存在足够文字时，释放未确认的语义子树。
    pub(super) fn emit(&mut self, n: &Node) -> R<Blocks> {
        let objects = self.objects(n)?;
        if objects.is_empty() {
            return Ok(vec![]);
        }
        let role = n.role.as_str();
        let mut blocks = match role {
            "L" => return self.list(n),
            "TOC" | "Index" => {
                let mut children = vec![];
                for child in n.nodes() {
                    children.extend(self.emit(child)?)
                }
                if children.is_empty() {
                    return Ok(vec![]);
                }
                vec![self.block(n, "index", children.into(), None, &objects)?]
            }
            "Table" => vec![self.table(n, &objects)?],
            "Figure" => vec![self.block(
                n,
                "image",
                escape_html(n.alt.as_deref().unwrap_or_default(), true).into(),
                None,
                &objects,
            )?],
            "Formula" => {
                let content = self.formula(n)?.unwrap_or_default();
                vec![self.block(n, "equation", content.into(), None, &objects)?]
            }
            "Code" => {
                let text = inline_span_plain_text(&self.spans(n)?);
                let mut b = self.block(n, "code", text.into(), None, &objects)?;
                b["guess_lang"] = n
                    .attributes
                    .get("Code")
                    .and_then(|v| v["Language"].as_str())
                    .map(|v| v.trim_start_matches('/'))
                    .filter(|s| !s.is_empty())
                    .unwrap_or("txt")
                    .into();
                vec![b]
            }
            _ => {
                let mut kind = match role {
                    "Title" => "doc_title",
                    "Note" | "FENote" => "page_footnote",
                    "BibEntry" => "ref_text",
                    "Aside" => "aside_text",
                    _ => "text",
                };
                let mut level = None;
                if role == "H" || heading(role) {
                    kind = "paragraph_title";
                    let depth = if role == "H" {
                        n.heading_depth.max(1)
                    } else {
                        role[1..].parse().unwrap_or(6)
                    };
                    level = Some(depth.min(5) + 1)
                }
                let mut parent = None;
                if role == "Caption"
                    && let Some(id) = n.references.iter().find(|k| {
                        self.roles
                            .get(*k)
                            .is_some_and(|s| matches!(s.as_str(), "Figure" | "Table"))
                    })
                {
                    parent = Some(id);
                    kind = if self.roles[id] == "Figure" {
                        "image_caption"
                    } else {
                        "table_caption"
                    };
                }
                let mut blocks = self.paragraph(n, kind)?;
                if blocks.is_empty() {
                    if n.actual_text.as_deref() == Some("")
                        || objects.iter().all(|o| {
                            self.pending.actual_members.contains(&o.index)
                                || self.pending.flattened.contains(&o.index)
                        })
                    {
                        return Ok(blocks);
                    }
                    return Err(format!("Empty text for {}", n.identity));
                }
                for b in &mut blocks {
                    if let Some(l) = level
                        && b["type"] == kind
                    {
                        b["level"] = l.into()
                    }
                    if b["type"] == "doc_title" {
                        b["level"] = 1.into()
                    }
                    if let Some(p) = parent {
                        b[KEY]["visual_parent"] = p.clone().into()
                    }
                }
                blocks
            }
        };
        if matches!(role, "Table" | "Figure") {
            for child in n.nodes().filter(|v| v.role == "Caption") {
                let members = self.objects(child)?;
                if members.is_empty() {
                    continue;
                }
                let content = fold(&self.spans(child)?)?;
                let mut b = self.block(
                    child,
                    if role == "Figure" {
                        "image_caption"
                    } else {
                        "table_caption"
                    },
                    content.into(),
                    None,
                    &members,
                )?;
                b[KEY]["visual_parent"] = n.identity.clone().into();
                blocks.push(b)
            }
        }
        Ok(blocks)
    }
    /// 对唯一链接与独立位图做双向覆盖检查，保留覆盖底色的路径，图外正文退回页面分析。
    pub(super) fn linked(&mut self, n: &Node, m: &[&Object]) -> R<Linked> {
        if n.role != "Link" || n.actual_text.is_some() {
            return Ok(None);
        }
        let mut nodes = n.nodes();
        let Some(f) = nodes.next() else {
            return Ok(None);
        };
        if nodes.next().is_some() || f.role != "Figure" || f.nodes().next().is_some() {
            return Ok(None);
        }
        let mut annotations = n
            .references_to_content()
            .filter_map(|v| self.page.annotations.get(v.object_id.as_ref()?));
        let Some(&(link_box, Some(ref uri))) = annotations.next() else {
            return Ok(None);
        };
        if annotations.next().is_some() {
            return Ok(None);
        }
        let Some(url) = sanitize_hyperlink_target(uri, LinkPolicy::default()) else {
            return Ok(None);
        };
        let visual = self.objects(f)?;
        let mut ids = visual.iter().map(|v| v.index).collect::<Indices>();
        let images = visual
            .iter()
            .filter(|o| o.kind == 3 && o.bbox.is_some())
            .collect::<Vec<_>>();
        if m.len() <= ids.len()
            || images.len() != 1
            || visual.iter().any(|o| !matches!(o.kind, 2 | 3))
        {
            return Ok(None);
        }
        let Some(b) = bounds(&visual) else {
            return Ok(None);
        };
        if geo::overlap(b, link_box, false).min(geo::overlap(link_box, b, false)) < 0.9 {
            return Ok(None);
        }
        let mut text = false;
        for o in m.iter().filter(|o| !ids.contains(&o.index)) {
            if o.kind != 1 || o.bbox.is_none_or(|b| geo::overlap(b, link_box, false) > 0.) {
                return Ok(None);
            }
            text |= o.chars.iter().any(visible)
        }
        if !text {
            return Ok(None);
        }
        let mut under = Indices::new();
        for o in self
            .page
            .objects
            .iter()
            .filter(|o| !ids.contains(&o.index) && !o.artifact)
        {
            let Some(a) = o.bbox else { continue };
            let overlap = geo::overlap(a, b, false);
            if o.kind == 1 && o.chars.iter().any(visible) && overlap > 0.1 {
                return Ok(None);
            }
            if !matches!(o.kind, 2..=4) || overlap < 0.5 {
                continue;
            }
            if !(o.kind == 2
                && o.path_index.is_some()
                && o.index < images[0].index
                && !self.claimed.contains(&o.index)
                && o.marks.is_empty()
                && o.mcid < 0
                && overlap >= 0.95
                && (0.45..=0.95).contains(&geo::overlap(b, a, false)))
            {
                return Ok(None);
            }
            under.insert(o.index);
        }
        let mut blocks = self.emit(f)?;
        ids.extend(&under);
        blocks[0][KEY]["link_target"] = url.into();
        blocks[0][KEY]["members"] = json!(ids);
        blocks[0]["_linked_raster_underlay"] = (!under.is_empty()).into();
        Ok(Some((blocks, ids)))
    }
}
