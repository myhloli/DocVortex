//! 普通嵌套列表和带独立图文块的分段列表。
use super::*;

/// 关闭一批连续项目并保留拆分后的起始编号。
fn finish(out: &mut Blocks, pending: &mut Blocks, ordered: bool, start: u64) {
    if pending.is_empty() {
        return;
    }
    let mut raw = json!({"type":"list","attribute":if ordered{"ordered"}else{"unordered"}});
    raw["content"] = Value::Array(pending.drain(..).map(|b| b.raw).collect());
    if ordered {
        raw["start"] = start.into()
    }
    out.push(Block::new(raw));
}
/// 合并同一个列表项的文字和下级列表。
fn parts(segments: impl IntoIterator<Item = Segment>) -> Result<Blocks> {
    let mut inline = Inline::default();
    let mut list = vec![];
    for seg in segments {
        match seg {
            Segment::Inline(v) => inline.extend(v),
            Segment::Block(b) if b.kind() == "list" => list.push(b),
            _ => (),
        }
    }
    let content = inline.strip()?;
    if !content.spans.is_empty() {
        list.insert(0, content.text_block())
    }
    Ok(list)
}
/// 把列表中的多个段落分行，避免普通行内样式节点引入额外换行。
fn append(parts: &mut Inline, rendered: Inline, paragraph: bool) {
    if rendered.spans.is_empty() {
        return;
    }
    if paragraph {
        let last = inline_span_plain_text(&parts.spans);
        if !last.is_empty() && !last.ends_with('\n') {
            append_text_span(&mut parts.spans, "\n", &[])
        }
    }
    parts.extend(rendered);
    if paragraph {
        append_text_span(&mut parts.spans, "\n", &[])
    }
}
impl Projector<'_> {
    /// 不含图文块的项目仍按旧版规则将子段落与嵌套列表分组。
    fn simple_item(&mut self, id: NodeId, style: Style, extras: &mut Blocks) -> Result<Blocks> {
        let mut content = Inline::default();
        let mut nested = vec![];
        for &i in &self.tree[id].children {
            let n = &self.tree[i];
            let tag = name(n);
            if !n.is_element() {
                if n.name == "#text" && !style.visibility_hidden {
                    content.extend(text(&n.value, style.text))
                }
                continue;
            }
            let child = self.css.resolve(n, style);
            if child.subtree_hidden {
                continue;
            }
            if matches!(tag, "ul" | "ol") {
                let (lists, extra) = self.list(i, child)?;
                nested.extend(lists);
                extras.extend(extra);
                continue;
            }
            if block_tag(tag) && self.resources.anchors().notes.contains_key(&i) {
                extras.extend(self.note(i, child)?);
                continue;
            }
            let segments = if block_tag(tag) {
                self.children(i, child)?
            } else {
                self.inline(i, style)?
            };
            let mut rendered = Inline::default();
            for seg in segments {
                match seg {
                    Segment::Inline(v) => rendered.extend(v),
                    Segment::Block(b) => extras.push(b),
                }
            }
            append(&mut content, rendered, block_tag(tag))
        }
        let content = content.strip()?;
        if !content.spans.is_empty() {
            nested.insert(0, content.text_block())
        }
        Ok(nested)
    }
    /// 存在图片、表格或公式时把独立块提升到列表外，后续可见项目从原编号继续。
    pub(super) fn list(&mut self, id: NodeId, style: Style) -> Result<(Blocks, Blocks)> {
        let complex = self.tree.descendants(id).any(|i| {
            matches!(
                name(&self.tree[i]),
                "figure" | "image" | "img" | "math" | "pre" | "svg" | "table"
            )
        });
        let ordered = name(&self.tree[id]) == "ol";
        let start = attr(&self.tree[id], "start")
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(1);
        let mut current = start;
        let mut ordinal = 0;
        let mut output = vec![];
        let mut children = vec![];
        let mut extras = vec![];
        let mut split = false;
        for i in self.tree.child_elements(id) {
            let n = &self.tree[i];
            let tag = name(n);
            if !matches!(tag, "li" | "ul" | "ol") {
                continue;
            }
            let item = self.css.resolve(n, style);
            if item.subtree_hidden {
                continue;
            }
            if self.resources.anchors().notes.contains_key(&i) {
                if complex {
                    finish(&mut output, &mut children, ordered, current);
                    output.extend(self.note(i, item)?);
                    split = true
                } else {
                    extras.extend(self.note(i, item)?)
                }
                continue;
            }
            if tag != "li" {
                let (nested, other) = self.list(i, item)?;
                if children.is_empty() {
                    output.extend(nested)
                } else {
                    children.extend(nested)
                }
                if complex && !other.is_empty() {
                    finish(&mut output, &mut children, ordered, current);
                    output.extend(other);
                    split = true
                } else {
                    extras.extend(other)
                }
                continue;
            }
            if !complex {
                children.extend(self.simple_item(i, item, &mut extras)?);
                continue;
            }
            let mut segments = vec![];
            for s in self.children(i, item)? {
                let seg = match s {
                    Segment::Block(mut b) if b.kind() == "text" => {
                        let value = b.raw["content"]
                            .as_array_mut()
                            .map(std::mem::take)
                            .unwrap_or_default();
                        Segment::Inline(Inline {
                            spans: value,
                            sources: b.sources,
                        })
                    }
                    other => other,
                };
                push(&mut segments, seg);
            }
            let first = segments
                .iter()
                .position(|s| matches!(s,Segment::Block(b)if b.kind()!="list"));
            let tail = first.map(|pos| segments.split_off(pos));
            let mut prefix = parts(segments)?;
            if prefix.is_empty() && tail.is_none() {
                continue;
            }
            if prefix.is_empty() {
                prefix.push(Inline::default().text_block())
            }
            if children.is_empty() {
                current = start.saturating_add(ordinal)
            }
            children.extend(prefix);
            if let Some(rest) = tail {
                finish(&mut output, &mut children, ordered, current);
                for s in rest {
                    match s {
                        Segment::Block(b) => output.push(b),
                        Segment::Inline(v) => {
                            let v = v.strip()?;
                            if !v.spans.is_empty() {
                                output.push(v.text_block())
                            }
                        }
                    }
                }
                split = true;
            }
            ordinal += 1;
        }
        finish(&mut output, &mut children, ordered, current);
        Ok(if split {
            (vec![], output)
        } else {
            (output, extras)
        })
    }
}
