//! 按图文顺序绑定图片题注、表注和代码注释。
use super::*;

/// 区分题注、脚注和普通段落，类别按完整词匹配。
fn annotation(n: &MarkupNode) -> Option<&'static str> {
    let token = |keys: &[&str], attrs: &[&str]| {
        attrs
            .iter()
            .filter_map(|k| n.attr(k))
            .flat_map(str::split_whitespace)
            .any(|word| keys.iter().any(|k| word.eq_ignore_ascii_case(k)))
    };
    if name(n) == "figcaption"
        || token(
            &[
                "caption",
                "figure-caption",
                "image-caption",
                "table-caption",
                "chart-caption",
                "code-caption",
                "docvortex-caption",
            ],
            &["class", "id"],
        )
        || token(&["caption", "doc-subtitle"], &["role"])
    {
        Some("caption")
    } else if token(
        &[
            "footnote",
            "figure-footnote",
            "image-footnote",
            "table-footnote",
            "chart-footnote",
            "code-footnote",
            "docvortex-footnote",
        ],
        &["class", "id"],
    ) || token(&["doc-footnote", "note"], &["role"])
    {
        Some("footnote")
    } else {
        None
    }
}
/// 原始算法与普通代码共享题注类型。
fn visual_type(block: &Block) -> Option<&str> {
    match block.kind() {
        "image" | "table" | "chart" => Some(block.kind()),
        "code" | "algorithm" => Some("code"),
        _ => None,
    }
}
impl Projector<'_> {
    /// 图片无有效来源时只保留确实存在的替代文字。
    pub(super) fn image(
        &mut self,
        id: NodeId,
        caption: Option<&str>,
        emit_alt: bool,
    ) -> Result<Blocks> {
        let n = &self.tree[id];
        let alt = caption
            .or_else(|| n.attr("alt").filter(|s| !s.is_empty()))
            .or_else(|| n.attr("title"))
            .unwrap_or("")
            .trim();
        let Some(resource) = self.resources.image(source(n))? else {
            return Ok(if alt.is_empty() {
                vec![]
            } else {
                vec![Block::simple("text", alt)]
            });
        };
        let mut block = json!({"type":"image","content":""});
        resource.attach(&mut block);
        let mut items = vec![Block::new(block)];
        let annotation = caption.unwrap_or(if emit_alt { alt } else { "" }).trim();
        if !annotation.is_empty() {
            items.push(Block::simple("image_caption", annotation))
        }
        Ok(items)
    }
    /// 确定显式图组以及带同级图注的普通语义容器。
    pub(super) fn is_figure(&self, id: NodeId) -> bool {
        let tag = name(&self.tree[id]);
        if tag == "figure" {
            return true;
        }
        if !matches!(tag, "aside" | "div" | "section")
            || !self
                .tree
                .child_elements(id)
                .any(|i| annotation(&self.tree[i]).is_some())
        {
            return false;
        }
        self.tree
            .child_elements(id)
            .filter(|&i| annotation(&self.tree[i]).is_none())
            .any(|i| {
                self.tree.elements(i).any(|c| {
                    matches!(
                        name(&self.tree[c]),
                        "img" | "image" | "pre" | "svg" | "table"
                    )
                })
            })
    }
    /// 前置题注跟随后一个视觉对象，其余题注跟随上一个对象；不跨父容器猜测。
    pub(super) fn figure(&mut self, id: NodeId, style: Style) -> Result<Blocks> {
        let mut blocks = vec![];
        let mut notes = vec![];
        let mut inline = Inline::default();
        let children = &self.tree[id].children;
        let emit_alt = !formula::classes(&self.tree[id], &["docvortex-figure"])
            && !self
                .tree
                .child_elements(id)
                .any(|i| annotation(&self.tree[i]).is_some());
        let mut first = None;
        let mut previous = None;
        for &i in children {
            let n = &self.tree[i];
            if !n.is_element() {
                if n.name == "#text" && !style.visibility_hidden {
                    inline.extend(text(&n.value, style.text))
                }
                continue;
            }
            if let Some(kind) = annotation(n) {
                notes.push((i, kind, previous));
                continue;
            }
            let start = blocks.len();
            match name(n) {
                "img" | "image" => {
                    flush(&mut blocks, &mut inline)?;
                    if !self.css.resolve(n, style).hidden() {
                        blocks.extend(self.image(i, None, emit_alt)?)
                    }
                }
                tag if block_tag(tag) => {
                    flush(&mut blocks, &mut inline)?;
                    blocks.extend(self.block(i, style)?)
                }
                _ => {
                    for s in self.inline(i, style)? {
                        match s {
                            Segment::Inline(v) => inline.extend(v),
                            Segment::Block(b) => {
                                flush(&mut blocks, &mut inline)?;
                                blocks.push(b)
                            }
                        }
                    }
                }
            }
            for (index, b) in blocks.iter().enumerate().skip(start) {
                if visual_type(b).is_some() {
                    previous = Some(index);
                    first.get_or_insert(index);
                }
            }
        }
        flush(&mut blocks, &mut inline)?;
        let mut mapped = HashMap::<usize, Blocks>::new();
        for (i, kind, index) in notes {
            let child = self.css.resolve(&self.tree[i], style);
            if child.subtree_hidden {
                continue;
            }
            let target = index.or(first);
            let field = target
                .and_then(|j| visual_type(&blocks[j]))
                .map_or_else(|| "text".to_owned(), |t| format!("{t}_{kind}"));
            let annotations = mapped.entry(target.unwrap_or(usize::MAX)).or_default();
            for seg in self.children(i, child)? {
                let mut b = match seg {
                    Segment::Block(b) => b,
                    Segment::Inline(v) => {
                        let v = v.strip()?;
                        if v.spans.is_empty() {
                            continue;
                        }
                        v.text_block()
                    }
                };
                if b.kind() == "text" {
                    b.raw["type"] = field.clone().into()
                }
                annotations.push(b);
            }
        }
        let mut out = Vec::with_capacity(blocks.len());
        for (j, b) in blocks.into_iter().enumerate() {
            out.push(b);
            if let Some(v) = mapped.remove(&j) {
                out.extend(v)
            }
        }
        if let Some(v) = mapped.remove(&usize::MAX) {
            out.extend(v)
        }
        Ok(out)
    }
    /// 内联 SVG 提取其文字描述与内嵌图片，避免把通用路径当成字符。
    pub(super) fn svg(&mut self, id: NodeId, style: Style) -> Result<Blocks> {
        let mut blocks = vec![];
        let mut texts = indexmap::IndexSet::new();
        let mut stack: Vec<_> = self
            .tree
            .child_elements(id)
            .rev()
            .map(|i| (i, style))
            .collect();
        while let Some((i, parent)) = stack.pop() {
            let n = &self.tree[i];
            let resolved = self.css.resolve(n, parent);
            if resolved.subtree_hidden {
                continue;
            }
            match name(n) {
                "title" | "desc" | "text" => {
                    let value = plain(&self.visible(i, resolved));
                    if !value.is_empty() {
                        texts.insert(value);
                    }
                }
                "image" => {
                    if !resolved.visibility_hidden {
                        blocks.extend(self.image(i, None, true)?)
                    }
                }
                _ => stack.extend(self.tree.child_elements(i).rev().map(|j| (j, resolved))),
            }
        }
        if !texts.is_empty() {
            blocks.insert(
                0,
                Block::simple("text", &texts.into_iter().collect::<Vec<_>>().join("\n")),
            )
        }
        Ok(blocks)
    }
}
