//! 协议中的嵌套列表、目录项及其专属锚点链接。
use super::*;
/// 保留叶子的原始编号，嵌套列表与普通页块采用各自的编号规则。
fn bind_index(n: &MarkupNode, item: &mut Item) -> Option<()> {
    if let Some(value) = number(n, "data-block-index")? {
        item.raw["index"] = value.into()
    }
    Some(())
}
/// 列表结构的标记和正文是不同载体，只有指定模式需还原文字标记。
pub(super) fn list(tree: &Markup, id: NodeId, expected: Option<&str>) -> Option<Item> {
    let n = &tree[id];
    let tag = name(n);
    if !matches!(tag, "ol" | "ul") || field(n, "data-block-type") != "list" {
        return None;
    }
    structural(tree, id)?;
    number(n, "data-block-index")?;
    let sub = field(n, "data-block-sub-type");
    if !matches!(sub, "" | "text" | "ref_text") || expected.is_some_and(|v| v != sub) {
        return None;
    }
    let classes = classes(n);
    if !classes.contains("docvortex-list") || classes.len() != 2 {
        return None;
    }
    let restore = classes.contains("docvortex-list--reference")
        || classes.contains("docvortex-list--explicit");
    let mut items = vec![];
    for i in tree.child_elements(id) {
        let li = &tree[i];
        if name(li) != "li" {
            return None;
        }
        let kind = field(li, "data-block-type");
        let mut nested = vec![];
        let mut content = None;
        let mut marker = None;
        for c in tree.child_elements(i) {
            let elem = &tree[c];
            if matches!(name(elem), "ol" | "ul") {
                nested.push(c)
            } else if exact(elem, "span", &["docvortex-list-content"]) && content.is_none() {
                inline(tree, c)?;
                content = Some(c)
            } else if exact(elem, "span", &["docvortex-list-marker"])
                && marker.is_none()
                && tree.child_elements(c).next().is_none()
            {
                marker = Some(c)
            } else {
                return None;
            }
        }
        if kind.is_empty() {
            if nested.is_empty() || content.is_some() || marker.is_some() {
                return None;
            }
        } else {
            structural(tree, i)?;
            if !matches!(kind, "text" | "ref_text") || content.is_none() && marker.is_some() {
                return None;
            }
            let mut item = Item::new(kind, content.map(Content::Inline).unwrap_or_default());
            if content.is_none() {
                item.raw["content"] = json!([])
            }
            bind_index(li, &mut item)?;
            if restore && let Some(c) = marker {
                item.marker = tree.raw_text(c).trim().into()
            }
            items.push(item);
        }
        for nested_id in nested {
            items.push(list(tree, nested_id, None)?)
        }
    }
    let start = number(n, "start")?.unwrap_or(1);
    let mut item = Item::new("list", Content::Children(items));
    item.raw["attribute"] = if tag == "ol" { "ordered" } else { "unordered" }.into();
    if tag == "ol" {
        item.raw["start"] = start.into()
    }
    if !sub.is_empty() {
        item.raw["sub_type"] = sub.into()
    }
    Some(item)
}
/// 校验目录根、编号和唯一列表。
pub(super) fn index(
    tree: &Markup,
    id: NodeId,
    expected: Option<u64>,
    targets: &Targets,
) -> Option<Item> {
    let n = &tree[id];
    if !exact(n, "nav", &["docvortex-index"]) || field(n, "data-block-type") != "index" {
        return None;
    }
    structural(tree, id)?;
    let index = number(n, "data-block-index")?;
    if expected.is_some() && expected != index {
        return None;
    }
    let container = only(tree, id)?;
    if name(&tree[container]) != "ul" {
        return None;
    }
    index_items(tree, container, false, targets)
}
/// 目录外壳按实际锚点归属解包；正文中其他链接仍交由普通超链接逻辑解析。
fn leaf(
    tree: &Markup,
    id: NodeId,
    kind: &str,
    children: &[NodeId],
    targets: &Targets,
) -> Option<Item> {
    if !matches!(kind, "doc_title" | "paragraph_title" | "text") {
        return None;
    }
    let n = &tree[id];
    let anchor = field(n, "data-anchor");
    let level = level(n, kind)?;
    if kind != "text" && anchor.is_empty() {
        return None;
    }
    let linked = children.iter().copied().find(|&i| {
        name(&tree[i]) == "a"
            && field(&tree[i], "href").strip_prefix('#').is_some_and(|s| {
                targets
                    .get(anchor)
                    .is_some_and(|ids| ids.contains(resources::decode(s).trim()))
            })
    });
    let content = if let Some(link) = linked {
        if children.len() != 1 {
            return None;
        }
        structural(tree, id)?;
        inline(tree, link)?;
        Content::Inline(link)
    } else {
        let mut fragment = Markup::empty();
        let root = fragment.append_element(ROOT, "div");
        let mut skip = false;
        for &i in &n.children {
            if tree[i].is_element() {
                skip = name(&tree[i]) == "ul"
            }
            if !skip {
                fragment.import(root, tree, i);
            }
        }
        inline(&fragment, root)?;
        Content::Fragment(fragment, root)
    };
    let mut item = Item::new(kind, content);
    attach_anchor(n, &mut item);
    bind_index(n, &mut item)?;
    if let Some(v) = level {
        item.raw["level"] = v.into()
    }
    Some(item)
}
/// 嵌套目录作为独立子项，标题跳转和普通文本引用互不覆盖。
fn index_items(tree: &Markup, id: NodeId, nested: bool, targets: &Targets) -> Option<Item> {
    structural(tree, id)?;
    if nested && field(&tree[id], "data-block-type") != "index" {
        return None;
    }
    let mut items = vec![];
    for i in tree.child_elements(id) {
        let n = &tree[i];
        if name(n) != "li" {
            return None;
        }
        let (sub, others): (Vec<_>, Vec<_>) = tree
            .child_elements(i)
            .partition(|&j| name(&tree[j]) == "ul");
        let kind = field(n, "data-block-type");
        if !kind.is_empty() {
            items.push(leaf(tree, i, kind, &others, targets)?)
        } else if !others.is_empty() || sub.is_empty() {
            return None;
        }
        for j in sub {
            items.push(index_items(tree, j, true, targets)?)
        }
    }
    let mut item = Item::new("index", Content::Children(items));
    if nested {
        bind_index(&tree[id], &mut item)?
    }
    Some(item)
}
