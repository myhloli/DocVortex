//! 列表、参考文献和目录。嵌套列表归入前一项，孤立的子列表保留匿名容器。
use super::{
    inline::spans,
    renderer::{Renderer, child_source},
    sanitizer::valid_text,
};
use crate::{
    fragments::{ListItemKind as Kind, parse_list_item_marker, strip_index_page_tail},
    list_style::{ListStyle, classify, content},
    markdown::assets::quote,
    planner::SourceNode,
};
use docvortex_common::{assets::escape_html, unicode::is_space};
use docvortex_schema::{Block, BlockType::*};
use std::fmt::Write;

struct Item {
    body: String,
    attrs: String,
}
impl Renderer<'_> {
    /// 目录只在目标存在时添加页内链接，同时去掉源文档附带的页号。
    fn index_item(&mut self, b: &Block, source: Option<&SourceNode>) -> Item {
        let mut label = spans(
            &strip_index_page_tail(b.spans()),
            Some(&self.targets),
            true,
            false,
        );
        let key = b
            .anchor
            .as_deref()
            .unwrap_or_default()
            .trim_matches(is_space);
        if !label.is_empty()
            && !key.is_empty()
            && let Some(target) = self.targets.get(key)
        {
            label = format!("<a href=\"#{}\">{label}</a>", quote(target, b""))
        }
        Item {
            body: label,
            attrs: self.attrs(b, source),
        }
    }
    /// 显式编号与正文分开保存，原生有序列表仅在序号跳跃时输出 value。
    fn list_item(
        &mut self,
        b: &Block,
        source: Option<&SourceNode>,
        style: &ListStyle,
        expected: &mut Option<u32>,
    ) -> Item {
        let parsed = parse_list_item_marker(b.spans());
        let ordered = parsed.kind == Kind::Ordered;
        let value = parsed.value;
        let (body, marker) = content(parsed, style.kind);
        let text = spans(&body, Some(&self.targets), true, false);
        let marker = marker.as_deref().unwrap_or_default();
        let mut attrs = self.attrs(b, source);
        if text.is_empty() && marker.is_empty() {
            return Item {
                body: String::new(),
                attrs: format!(r#"class="docvortex-list-item--markerless" {attrs}"#),
            };
        }
        let explicit = style.kind == "explicit";
        if explicit {
            attrs.push_str(r#" class="docvortex-list-item--explicit""#)
        }
        if style.tag == "ol"
            && ordered
            && let Some(v) = value
        {
            if expected.is_some_and(|prior| prior != v) {
                write!(attrs, r#" value="{v}""#).unwrap()
            }
            *expected = v.checked_add(1);
        }
        let mut body = String::new();
        if explicit || !marker.is_empty() {
            write!(
                body,
                r#"<span class="docvortex-list-marker">{}</span>"#,
                escape_html(&valid_text(marker), false)
            )
            .unwrap()
        }
        write!(
            body,
            r#"<span class="docvortex-list-content">{text}</span>"#
        )
        .unwrap();
        Item { body, attrs }
    }
    /// 复用目录及列表容器的嵌套逻辑，子项的物理引用与各自的元素一一对应。
    pub(super) fn list(&mut self, b: &Block, source: Option<&SourceNode>, top: bool) -> String {
        let style = (b.kind == List).then(|| classify(b));
        let mut items: Vec<Item> = vec![];
        let mut expected = None;
        for (i, child) in b.children().iter().enumerate() {
            let child_map = child_source(source, i);
            if child.kind == b.kind {
                let nested = self.list(child, child_map, false);
                if nested.is_empty() {
                    continue;
                }
                if items.is_empty() {
                    items.push(Item {
                        body: String::new(),
                        attrs: r#"class="docvortex-list-item--orphan""#.into(),
                    })
                }
                items.last_mut().unwrap().body.push_str(&nested);
            } else if let Some(style) = &style {
                items.push(self.list_item(child, child_map, style, &mut expected))
            } else {
                items.push(self.index_item(child, child_map))
            }
        }
        let mut inner = String::new();
        for item in items {
            if !item.body.is_empty() {
                write!(inner, "<li {}>{}</li>", item.attrs, item.body).unwrap()
            }
        }
        if inner.is_empty() {
            return String::new();
        }
        let mut attrs = self.attrs(b, source);
        if let Some(ListStyle {
            tag,
            kind,
            number,
            start,
        }) = style
        {
            if let Some(n) = number {
                write!(attrs, r#" type="{n}""#).unwrap()
            }
            if let Some(start) = start {
                write!(attrs, r#" start="{start}""#).unwrap()
            }
            format!(
                r#"<{tag} class="docvortex-list docvortex-list--{kind}" {attrs}>{inner}</{tag}>"#
            )
        } else if top {
            format!(
                r#"<nav class="docvortex-index" aria-label="Table of contents" {attrs}><ul>{inner}</ul></nav>"#
            )
        } else {
            format!("<ul {attrs}>{inner}</ul>")
        }
    }
}
