//! 保留被正文引用、但在正文筛选时排除的脚注。
use super::*;
use indexmap::IndexMap;
use std::collections::HashSet;

/// 仅补入尚未保留且可见的同文档脚注。继承样式原样作用于新副本。
pub(super) fn append(
    selected: &mut Markup,
    root: NodeId,
    source: &Markup,
    body: NodeId,
    css: &Stylesheet,
    context: &resources::Context<'_>,
) -> NodeId {
    let mut wanted: HashSet<String> = selected
        .elements(root)
        .filter(|&i| name(&selected[i]) == "a")
        .filter_map(|i| context.same(selected[i].attr("href")?))
        .collect();
    if wanted.is_empty() {
        return root;
    }
    for i in selected.elements(root) {
        if let Some(id) = element_id(&selected[i]) {
            wanted.remove(id);
        }
    }
    if wanted.is_empty() {
        return root;
    }
    let mut targets = IndexMap::new();
    for i in source.elements(body) {
        if let Some(id) = element_id(&source[i])
            && wanted.contains(id)
            && note_semantic(&source[i], false).is_some()
        {
            targets.insert(id, i);
        }
    }
    let mut wrapper = None;
    for (_, i) in targets {
        let Some(style) = inherited(source, i, css, false) else {
            continue;
        };
        if css.resolve(&source[i], style).subtree_hidden {
            continue;
        }
        let mut parent = *wrapper.get_or_insert_with(|| selected.wrap_at(ROOT, 0, "div"));
        let [bold, italic, underline, strike, sup, sub] = style.text.0;
        let mut declarations = vec![];
        if bold {
            declarations.push("font-weight:bold")
        }
        if italic {
            declarations.push("font-style:italic")
        }
        match (underline, strike) {
            (true, true) => declarations.push("text-decoration:underline line-through"),
            (true, false) => declarations.push("text-decoration:underline"),
            (false, true) => declarations.push("text-decoration:line-through"),
            _ => (),
        }
        if sup {
            declarations.push("vertical-align:super")
        } else if sub {
            declarations.push("vertical-align:sub")
        }
        if style.visibility_hidden {
            declarations.push("visibility:hidden")
        }
        if !declarations.is_empty() {
            parent = selected.append_element(parent, "div");
            selected[parent]
                .attrs
                .insert("style".into(), declarations.join(";"));
            if sup && sub {
                parent = selected.append_element(parent, "sub");
            }
        }
        selected.import(parent, source, i);
    }
    wrapper.unwrap_or(root)
}
