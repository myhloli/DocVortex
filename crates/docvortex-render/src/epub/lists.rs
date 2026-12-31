//! 阅读器目录外，正文保留去页码的可见目录与嵌套列表。
use super::Renderer;
use crate::{
    fragments::{ListItemKind, parse_list_item_marker, strip_index_page_tail},
    list_style::{self, ListStyle},
    markdown::assets::quote,
    xml::Element,
};
use docvortex_common::unicode::is_space;
use docvortex_schema::{Block, BlockType::List, inline_text};
impl Renderer<'_> {
    /// 编号断点通过 value 保留；混合标号不交给阅读器重新编号。
    fn list_entry(&mut self, b: &Block, style: &ListStyle, next: &mut Option<u32>) -> Element {
        let parsed = parse_list_item_marker(b.spans());
        let explicit = style.kind == "explicit";
        let mut li = Element::new("li");
        if explicit {
            li.set("class", "docvortex-list-item--explicit")
        }
        if style.tag == "ol"
            && parsed.kind == ListItemKind::Ordered
            && let Some(n) = parsed.value
        {
            if next.is_some_and(|v| v != n) {
                li.set("value", n.to_string())
            }
            *next = n.checked_add(1)
        }
        let (body, marker) = list_style::content(parsed, style.kind);
        if explicit || marker.as_ref().is_some_and(|s| !s.is_empty()) {
            let mut label = Element::new("span").attr("class", "docvortex-list-marker");
            label.text(marker.as_deref().unwrap_or_default());
            li.push(label)
        }
        let mut inner = Element::new("span").attr("class", "docvortex-list-content");
        self.spans(&mut inner, &body, false, false);
        li.push(inner);
        li
    }
    /// 无对应锚点的目录项仍保留原文，已解析的目录项创建内部链接。
    fn index_entry(&mut self, b: &Block) -> Option<Element> {
        let content = strip_index_page_tail(b.spans());
        if inline_text(&content).trim_matches(is_space).is_empty() {
            return None;
        }
        let mut li = Element::new("li");
        if let Some(id) = self.anchors.target(b) {
            let mut a = Element::new("a").attr("href", format!("#{}", quote(id, b"")));
            self.spans(&mut a, &content, false, false);
            li.push(a)
        } else {
            self.spans(&mut li, &content, false, false)
        }
        Some(li)
    }
    /// 持有前一项直至遇到下个叶节点，避免嵌套列表脱离对应条目。
    pub(super) fn list(&mut self, b: &Block) -> Option<Element> {
        let style = (b.kind == List).then(|| list_style::classify(b));
        let mut container = if let Some(s) = &style {
            let mut root = Element::new(s.tag).attr(
                "class",
                format!("docvortex-list docvortex-list--{}", s.kind),
            );
            if let Some(number) = s.number {
                root.set("type", number.to_string())
            }
            if let Some(start) = s.start {
                root.set("start", start.to_string())
            }
            root
        } else {
            Element::new("ul")
        };
        let mut last: Option<Element> = None;
        let mut next = None;
        for child in b.children() {
            if child.kind == b.kind {
                if let Some(nested) = self.list(child) {
                    last.get_or_insert_with(|| {
                        Element::new("li").attr("class", "docvortex-list-item--orphan")
                    })
                    .push(nested)
                }
                continue;
            }
            let li = if let Some(s) = &style {
                self.list_entry(child, s, &mut next)
            } else if let Some(li) = self.index_entry(child) {
                li
            } else {
                continue;
            };
            if let Some(prev) = last.replace(li) {
                container.push(prev)
            }
        }
        if let Some(li) = last {
            container.push(li)
        }
        container.visible().then_some(container)
    }
}
