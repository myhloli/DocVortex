//! 行内样式、公式、超链接和代码的有序投影。
use super::*;

impl Projector<'_> {
    /// 依 DOM 次序遍历文字和元素，避免图像等附带块挪到文末。
    pub(super) fn children(&mut self, id: NodeId, style: Style) -> Result<Vec<Segment>> {
        let mut segments = vec![];
        for &i in &self.tree[id].children {
            let n = &self.tree[i];
            if n.is_element() {
                for s in self.inline(i, style)? {
                    push(&mut segments, s)
                }
            } else if !style.visibility_hidden && n.name == "#text" {
                push(&mut segments, Segment::Inline(text(&n.value, style.text)))
            }
        }
        Ok(segments)
    }
    /// 针对首个可见行内片段登记来源位置，供 EPUB 后向链接。
    pub(super) fn inline(&mut self, id: NodeId, parent: Style) -> Result<Vec<Segment>> {
        let n = &self.tree[id];
        let style = self.css.resolve(n, parent);
        let tag = name(n);
        if style.subtree_hidden
            || skipped(tag)
            || style.visibility_hidden && matches!(tag, "br" | "img" | "image" | "math" | "code")
        {
            return Ok(vec![]);
        }
        let items = |v: Vec<Value>| {
            if v.is_empty() {
                vec![]
            } else {
                vec![Segment::Inline(Inline::new(v))]
            }
        };
        let mut segments = match tag {
            "br" => items(text_spans("\n", &[])),
            "img" | "image" => self
                .image(id, None, true)?
                .into_iter()
                .map(Segment::Block)
                .collect(),
            "math" => {
                if let Some(f) = formula::extract(self.tree, id) {
                    if f.block {
                        vec![Segment::Block(Block::new(
                            json!({"type":"equation","content":f.latex}),
                        ))]
                    } else {
                        let mut spans = vec![];
                        append_equation_span(&mut spans, &f.latex);
                        items(spans)
                    }
                } else {
                    items(text_spans(&plain(&self.visible(id, style)), &[]))
                }
            }
            "code" => {
                let mut spans = vec![];
                append_code_span(&mut spans, &self.visible(id, style));
                items(spans)
            }
            _ if block_tag(tag) => self
                .block(id, parent)?
                .into_iter()
                .map(Segment::Block)
                .collect(),
            _ => {
                let mut children = self.children(id, style)?;
                if tag == "a"
                    && let Some(url) = self.resources.link(href(n))
                {
                    for segment in &mut children {
                        if let Segment::Inline(inner) = segment {
                            let spans = std::mem::take(&mut inner.spans);
                            append_hyperlink_span(&mut inner.spans, spans, Some(&url));
                        }
                    }
                }
                children
            }
        };
        if self.track && !style.visibility_hidden && element_id(n).is_some() {
            for seg in &mut segments {
                if let Segment::Inline(v) = seg
                    && !inline_span_plain_text(&v.spans).trim().is_empty()
                {
                    v.sources.push(id);
                    break;
                }
            }
        }
        Ok(segments)
    }
    /// 只接受 pre 或直接 code 子元素中完整的语言标识。
    pub(super) fn code_hint(&self, id: NodeId) -> Option<&str> {
        let valid = |s: &str| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.+#-".contains(&b))
        };
        for i in std::iter::once(id).chain(
            self.tree
                .child_elements(id)
                .filter(|&i| name(&self.tree[i]) == "code"),
        ) {
            let n = &self.tree[i];
            for key in ["data-language", "data-lang"] {
                if let Some(value) = attr(n, key)
                    && valid(value)
                {
                    return Some(value);
                }
            }
            for token in n.attr("class").unwrap_or("").split_whitespace() {
                for prefix in ["language-", "lang-"] {
                    if token
                        .get(..prefix.len())
                        .is_some_and(|s| s.eq_ignore_ascii_case(prefix))
                        && valid(&token[prefix.len()..])
                    {
                        return Some(&token[prefix.len()..]);
                    }
                }
            }
        }
        None
    }
}
