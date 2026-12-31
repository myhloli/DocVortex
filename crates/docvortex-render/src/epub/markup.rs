//! 复制静态 XHTML 结构，过滤活动内容和无效的父子关系。
use super::{Renderer, inline::text};
use crate::{
    html::sanitizer::{ACTIVE, ALLOWED, PHRASING, attributes, supports_markup},
    xml::{Element, normalize},
};
use docvortex_common::markup::{Markup, NodeId, ROOT};
const EXTRA: &[&str] = &["head", "summary", "mark", "kbd", "details"];
const VOID: &[&str] = &["br", "col", "img"];

/// 只有已知配对元素或独立元素出现时才把源内容解释为标记。
pub(super) fn supported(content: &str) -> bool {
    supports_markup(content, EXTRA, VOID)
}
/// 可读替代文本按节点分隔，不引入标签与属性。
pub(super) fn plain(content: &str) -> String {
    if supported(content) {
        Markup::parse_explicit(content).text(ROOT, " ", true)
    } else {
        normalize(content).trim().to_owned()
    }
}
/// 检查子节点的内容模型，违反结构的非活动节点只展开可见内容。
fn permitted(parent: &str, tag: &str) -> bool {
    if !ALLOWED.contains(&tag) && !EXTRA.contains(&tag) {
        return false;
    }
    if (PHRASING.contains(&parent) || matches!(parent, "kbd" | "mark"))
        && matches!(
            tag,
            "blockquote" | "details" | "div" | "ol" | "p" | "pre" | "table" | "ul" | "li"
        )
    {
        return false;
    }
    match tag {
        "caption" | "colgroup" | "thead" | "tbody" | "tfoot" => parent == "table",
        "td" | "th" => parent == "tr",
        "tr" => matches!(parent, "table" | "thead" | "tbody" | "tfoot"),
        "col" => parent == "colgroup",
        "a" => parent != "a",
        _ => true,
    }
}
enum Event {
    Open(NodeId),
    Close,
    Orphan,
}
/// 将子节点反向入栈，列表中非条目元素额外包裹匿名条目。
fn children(tree: &Markup, id: NodeId, list: bool, events: &mut Vec<Event>) {
    for &child in tree[id].children.iter().rev() {
        let n = &tree[child];
        if list && !n.is_element() && n.value.trim().is_empty() {
            continue;
        }
        if list && n.name != "li" {
            events.push(Event::Close);
            events.push(Event::Open(child));
            events.push(Event::Orphan)
        } else {
            events.push(Event::Open(child))
        }
    }
}
impl Renderer<'_> {
    /// 使用显式事件栈保持文本尾部、嵌套顺序和资源解析顺序，深层 HTML 不递归调用。
    pub(super) fn markup(&mut self, target: &mut Element, source: &str) {
        let tree = Markup::parse_explicit(&normalize(source));
        let mut events = vec![];
        let mut open = vec![std::mem::take(target)];
        children(&tree, ROOT, false, &mut events);
        while let Some(event) = events.pop() {
            let id = match event {
                Event::Close => {
                    let el = open.pop().unwrap();
                    open.last_mut().unwrap().push(el);
                    continue;
                }
                Event::Orphan => {
                    open.push(Element::new("li"));
                    continue;
                }
                Event::Open(id) => id,
            };
            let parent = open.last_mut().unwrap();
            let node = &tree[id];
            let name = node.name.as_str();
            if name == "#text" {
                text(parent, &node.value, true);
                continue;
            }
            if !node.is_element() || name == "head" || ACTIVE.contains(&name) {
                continue;
            }
            if !permitted(&parent.name, name) {
                children(&tree, id, false, &mut events);
                continue;
            }
            if name == "eq" {
                self.equation(parent, &tree.text(id, "", false), false);
                continue;
            }
            if name == "img" {
                let alt = node.attr("alt").unwrap_or_default();
                if let Some(src) = node.attr("src").and_then(|s| self.assets.embedded(s)) {
                    let mut img = Element::new("img").attr("src", src).attr("alt", alt);
                    if let Some(t) = node.attr("title").filter(|s| !s.is_empty()) {
                        img.set("title", t)
                    }
                    parent.push(img)
                } else {
                    text(parent, alt, false)
                }
                continue;
            }
            let mut current = if name == "a" {
                let Some(link) = self
                    .anchors
                    .link(node.attr("href").unwrap_or_default(), node.attr("title"))
                else {
                    children(&tree, id, false, &mut events);
                    continue;
                };
                link
            } else {
                Element::new(name)
            };
            if matches!(name, "th" | "td" | "ol" | "li" | "col" | "colgroup")
                && !(name == "colgroup" && node.children.iter().any(|&c| tree[c].name == "col"))
            {
                for (key, value) in attributes(node) {
                    current.set(&key, value)
                }
            }
            if VOID.contains(&name) {
                parent.push(current);
                continue;
            }
            if name == "li" && !matches!(parent.name.as_str(), "ol" | "ul") {
                open.push(Element::new("ul"));
                events.push(Event::Close);
            }
            open.push(current);
            events.push(Event::Close);
            children(&tree, id, matches!(name, "ol" | "ul"), &mut events)
        }
        *target = open.pop().unwrap();
    }
}
