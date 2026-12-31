//! 在结构验证阶段区分富文本、图片、代码、算法、表格和新旧流程图载体。
use super::*;
use std::fmt::Write;

/// 处理单纯文本和含元素的富内容；公式恢复为语义 eq 元素。
pub(super) fn restore(
    projector: &mut Projector<'_>,
    parent: NodeId,
    start: usize,
) -> Result<String> {
    let tree = projector.tree;
    let nodes = &tree[parent].children[start..];
    if !nodes.iter().any(|&i| {
        tree.elements(i)
            .any(|j| block_tag(name(&tree[j])) || matches!(name(&tree[j]), "img" | "image"))
    }) {
        let mut out = String::new();
        for &i in nodes {
            if tree[i].name == "#text" {
                out.push_str(&tree[i].value)
            } else {
                out.push_str(&tree.raw_text(i))
            }
        }
        return Ok(out.trim().to_owned());
    }
    let mut pending = nodes.iter().rev().map(|&i| (i, false)).collect::<Vec<_>>();
    let mut out = String::new();
    while let Some((i, close)) = pending.pop() {
        let n = &tree[i];
        if close {
            write!(out, "</{}>", n.name).unwrap();
            continue;
        }
        if n.name == "#text" {
            out.push_str(&escape_html(&n.value, false));
            continue;
        }
        if !n.is_element() {
            continue;
        }
        if name(n) == "math"
            && field(n, "data-block-type") == "equation"
            && let Some(f) = formula::extract(tree, i)
        {
            write!(out, "<eq>{}</eq>", escape_html(&f.latex, false)).unwrap();
            continue;
        }
        write!(out, "<{}", n.name).unwrap();
        for (k, v) in &n.attrs {
            // 结构校验成功后才经原有受限资源上下文读取图片，交给公共物化流程统一命名。
            let image = if name(n) == "img" && k == "src" {
                projector.resources.image(v)?
            } else {
                None
            };
            let v = image.as_ref().map_or(v.as_str(), Image::source);
            let q = if v.contains('"') && !v.contains('\'') {
                '\''
            } else {
                '"'
            };
            let value = v.replace('&', "&amp;").replace(q, "&quot;");
            write!(out, " {k}={q}{value}{q}").unwrap()
        }
        out.push('>');
        if !n.is_void() {
            pending.push((i, true));
            pending.extend(n.children.iter().rev().map(|&j| (j, false)))
        }
    }
    Ok(out.trim().to_owned())
}
/// 图片及表格的文字载荷可以为空。
fn literal(kind: &str, value: impl Into<String>, image: Option<NodeId>) -> Item {
    let mut item = Item::new(kind, Content::Ready);
    item.raw["content"] = Value::String(value.into());
    item.image = image;
    item
}
/// 代码只接受纯文字载体，算法保持行内结构。
fn code(tree: &Markup, id: NodeId, sub: &str) -> Option<Item> {
    structural(tree, id)?;
    if sub == "code" {
        let pre = only(tree, id)?;
        if name(&tree[pre]) != "pre" {
            return None;
        }
        let code = plain_code(tree, pre)?;
        return Some(literal("code", tree.raw_text(code), None));
    }
    if tree.child_elements(id).next().is_none() {
        let mut item = Item::new("algorithm", Content::Ready);
        item.raw["content"] = json!([]);
        return Some(item);
    }
    let inner = only(tree, id)?;
    if !exact(&tree[inner], "div", &["docvortex-algorithm"]) {
        return None;
    }
    inline(tree, inner)?;
    let mut fragment = Markup::empty();
    let root = fragment.append_element(ROOT, "div");
    for &i in &tree[inner].children {
        fragment.import(root, tree, i);
    }
    Some(Item::new("algorithm", Content::Fragment(fragment, root)))
}
/// 代码节点不得夹带普通元素或多个并列载体。
fn plain_code(tree: &Markup, pre: NodeId) -> Option<NodeId> {
    structural(tree, pre)?;
    let child = only(tree, pre)?;
    (name(&tree[child]) == "code" && tree.child_elements(child).next().is_none()).then_some(child)
}
/// 空表格、结构表格、文字表格和图片表格区分处理。
fn table(tree: &Markup, id: NodeId) -> Option<Item> {
    structural(tree, id)?;
    if tree.child_elements(id).next().is_none() {
        return Some(literal("table", "", None));
    }
    let i = only(tree, id)?;
    let n = &tree[i];
    if name(n) == "table" {
        let start = tree[id].children.iter().position(|&x| x == i)?;
        return Some(Item::new("table", Content::Rich(id, start)));
    }
    if (exact(n, "pre", &["docvortex-table-text"]) || exact(n, "pre", &["docvortex-raw-fallback"]))
        && tree.child_elements(i).next().is_none()
    {
        return Some(literal("table", tree.raw_text(i), None));
    }
    exact(n, "img", &["docvortex-table-image"]).then(|| literal("table", "", Some(i)))
}
/// 新旧流程图都必须有唯一空画布、可辨识的代码源和合法的可选图片。
fn flowchart(tree: &Markup, id: NodeId, children: &[NodeId], legacy: bool) -> Option<Item> {
    structural(tree, id)?;
    let &details = children.last()?;
    if !exact(
        &tree[details],
        "details",
        &["docvortex-details", "docvortex-flowchart-details"],
    ) {
        return None;
    }
    structural(tree, details)?;
    let members = tree.child_elements(details).collect::<Vec<_>>();
    let (canvas, primary) = if legacy {
        if children.len() != 2 || members.len() != 2 {
            return None;
        }
        let display = children[0];
        structural(tree, display)?;
        let parts = tree.child_elements(display).collect::<Vec<_>>();
        match parts.as_slice() {
            [canvas] => (*canvas, None),
            [canvas, image] if exact(&tree[*image], "img", &["docvortex-flowchart-fallback"]) => {
                (*canvas, Some(*image))
            }
            _ => return None,
        }
    } else {
        if members.len() != 3 {
            return None;
        }
        let image = match children {
            [_] => None,
            [i, _] if exact(&tree[*i], "img", &["docvortex-image"]) => Some(*i),
            _ => return None,
        };
        let host = members[1];
        if !exact(&tree[host], "div", &["docvortex-flowchart"]) {
            return None;
        }
        structural(tree, host)?;
        (only(tree, host)?, image)
    };
    if !exact(&tree[canvas], "div", &["docvortex-flowchart-canvas"])
        || tree.child_elements(canvas).next().is_some()
    {
        return None;
    }
    structural(tree, canvas)?;
    let summary = members[0];
    if name(&tree[summary]) != "summary"
        || tree.child_elements(summary).next().is_some()
        || !matches!(
            tree.raw_text(summary).trim(),
            "flowchart" | "flowchart source"
        )
    {
        return None;
    }
    let pre = *members.last()?;
    if !exact(&tree[pre], "pre", &["docvortex-flowchart-source"]) {
        return None;
    }
    let source = tree.raw_text(plain_code(tree, pre)?);
    let value = source.trim_matches('\n');
    let content = if value.is_empty() {
        String::new()
    } else {
        format!("```mermaid\n{value}\n```")
    };
    Some(literal("image", content, primary))
}
/// 主图只能占据唯一保留位置；其他内容遵循富文本或详情载体规则。
fn rich(tree: &Markup, id: NodeId, kind: &str, sub: &str) -> Option<Item> {
    let children = tree.child_elements(id).collect::<Vec<_>>();
    let legacy = children.first().is_some_and(|&i| {
        name(&tree[i]) == "div" && formula::classes(&tree[i], &["docvortex-flowchart"])
    });
    if kind == "image"
        && (legacy
            || children.iter().any(|&i| {
                name(&tree[i]) == "details"
                    && formula::classes(&tree[i], &["docvortex-flowchart-details"])
            }))
    {
        return flowchart(tree, id, &children, legacy);
    }
    let token = if kind == "image" {
        "docvortex-image"
    } else {
        "docvortex-chart-image"
    };
    let primary = children
        .first()
        .copied()
        .filter(|&i| exact(&tree[i], "img", &[token]));
    if tree.descendants(id).any(|i| {
        Some(i) != primary
            && formula::classes(
                &tree[i],
                &[
                    "docvortex-image",
                    "docvortex-chart-image",
                    "docvortex-flowchart-fallback",
                    "docvortex-table-image",
                ],
            )
    }) {
        return None;
    }
    if primary.is_none() {
        return Some(Item::new(kind, Content::Rich(id, 0)));
    }
    structural(tree, id)?;
    if children.len() == 1 {
        return Some(literal(kind, "", primary));
    }
    if children.len() != 2 {
        return None;
    }
    let details = children[1];
    if !exact(&tree[details], "details", &["docvortex-details"]) {
        return None;
    }
    let summary = tree.child_elements(details).next()?;
    let j = tree[details].children.iter().position(|&x| x == summary)?;
    if tree[details].children[..j]
        .iter()
        .any(|&x| !tree[x].value.trim().is_empty())
        || name(&tree[summary]) != "summary"
        || tree.child_elements(summary).next().is_some()
    {
        return None;
    }
    let label = if !sub.is_empty() {
        sub
    } else if kind == "image" {
        "image content"
    } else {
        "chart content"
    };
    if tree.raw_text(summary).trim() != label {
        return None;
    }
    let mut item = Item::new(kind, Content::Rich(details, j + 1));
    item.image = primary;
    Some(item)
}
/// 视觉组恰有一个主体，子项顺序、题注锚点和语言标记必须保留。
pub(super) fn parse(
    tree: &Markup,
    root: NodeId,
    kind: &str,
    sub: &str,
    lang: &str,
    index: Option<u64>,
) -> Option<Vec<Item>> {
    if name(&tree[root]) != "figure" {
        return None;
    }
    structural(tree, root)?;
    let body = if kind == "code" && sub == "algorithm" {
        "algorithm_body".into()
    } else {
        format!("{kind}_body")
    };
    let caption = format!("{kind}_caption");
    let footnote = format!("{kind}_footnote");
    let mut found = false;
    let mut children = vec![];
    for i in tree.child_elements(root) {
        let n = &tree[i];
        let role = field(n, "data-block-type");
        let child_index = number(n, "data-block-index")?;
        if role == body {
            if found
                || !exact(
                    n,
                    "div",
                    &[
                        "docvortex-visual-body",
                        &format!("docvortex-visual-body--{kind}"),
                    ],
                )
                || index.is_some() && index != child_index
            {
                return None;
            }
            let mut item = match kind {
                "code" => code(tree, i, sub)?,
                "table" => table(tree, i)?,
                _ => rich(tree, i, kind, sub)?,
            };
            if !sub.is_empty() {
                item.raw["sub_type"] = sub.into()
            }
            if !lang.is_empty() {
                item.raw["guess_lang"] = lang.into()
            }
            children.push(item);
            found = true;
        } else if (role == caption || role == footnote) && name(n) == "p" {
            inline(tree, i)?;
            let mut item = Item::new(role, Content::Inline(i));
            attach_anchor(n, &mut item);
            children.push(item)
        } else {
            return None;
        }
    }
    found.then_some(children)
}
