//! 以稳定文档身份、语义角色和可见次序建立页内及跨章节目标。
use super::*;
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[derive(Default)]
pub struct Anchors {
    pub headings: HashMap<NodeId, String>,
    pub notes: HashMap<NodeId, String>,
    pub labels: HashMap<String, String>,
    pub targets: HashMap<String, String>,
    pub start: Option<String>,
}
/// 先按原始值选择 id 或命名空间内的 XML 标识，再去空白。HTML 字面 xml:id 不参与跳转。
pub fn element_id(n: &MarkupNode) -> Option<&str> {
    n.attr("id")
        .filter(|value| !value.is_empty())
        .or_else(|| n.attr(XML_ID))
        .map(str::trim)
        .filter(|value| !value.is_empty())
}
/// 使用源位置、身份与序号确定固定长度锚点。
pub fn canonical(prefix: &str, key: &str, identity: &str) -> String {
    let digest = Sha256::digest(format!("{key}#{identity}").as_bytes());
    format!("{prefix}-{}", hex::encode(&digest[..10]))
}
/// 沿父链保留继承，EPUB 的可见性以正文为起点。
pub fn inherited(tree: &Markup, id: NodeId, css: &Stylesheet, epub: bool) -> Option<Style> {
    let mut chain = vec![];
    for p in tree.ancestors(id).take_while(|&i| i != ROOT) {
        chain.push(p);
        if epub && name(&tree[p]) == "body" {
            break;
        }
    }
    let mut style = Style::default();
    for i in chain.into_iter().rev() {
        style = css.resolve(&tree[i], style);
        if style.subtree_hidden {
            return None;
        }
    }
    Some(style)
}
/// 仅剥除成对并且内部没有同种引号的 EPUB 类型外引号。
fn unquote(s: &str) -> &str {
    let text = s.trim();
    for (l, r) in [('"', '"'), ('\'', '\''), ('“', '”'), ('‘', '’')] {
        if let Some(t) = text.strip_prefix(l).and_then(|x| x.strip_suffix(r))
            && !t.contains([l, r])
        {
            return t.trim();
        }
    }
    text
}
/// HTML 与 EPUB 的脚注角色有不同的标签范围和类型声明优先级。
pub fn note_semantic(n: &MarkupNode, epub: bool) -> Option<&'static str> {
    if epub && !block_tag(name(n)) && name(n) != "li" {
        return None;
    }
    if !epub
        && (n
            .attr("data-block-type")
            .is_some_and(|s| s.eq_ignore_ascii_case("page_footnote"))
            || formula::classes(n, &["docvortex-page-footnote"]))
    {
        return Some("note");
    }
    let normalized = |s: &str| {
        if epub {
            unquote(s).to_lowercase()
        } else {
            s.to_lowercase()
        }
    };
    let types: Vec<_> = n
        .attrs
        .iter()
        .filter(|(k, _)| k.rsplit(':').next() == Some("type"))
        .map(|(_, v)| normalized(v))
        .collect();
    for t in ["footnote", "endnote", "rearnote"] {
        if types.iter().any(|s| {
            s.split_whitespace()
                .any(|word| if epub { unquote(word) == t } else { word == t })
        }) {
            return Some(t);
        }
    }
    ["doc-footnote", "doc-endnote"].into_iter().find(|r| {
        n.attr("role")
            .is_some_and(|s| s.split_whitespace().any(|v| v.eq_ignore_ascii_case(r)))
    })
}
/// 只给可产生真实文本块的脚注注册目标，避免跳转落到图片或空白。
fn has_text(tree: &Markup, i: NodeId, css: &Stylesheet, style: Style, epub: bool) -> bool {
    for &j in &tree[i].children {
        let n = &tree[j];
        let tag = name(n);
        if n.name == "#text" {
            if (epub || !style.visibility_hidden) && !n.value.trim().is_empty() {
                return true;
            }
            continue;
        }
        if !n.is_element()
            || skipped(tag)
            || matches!(
                tag,
                "figure"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "math"
                    | "ol"
                    | "pre"
                    | "svg"
                    | "table"
                    | "ul"
            )
            || epub && matches!(tag, "img" | "image")
        {
            continue;
        }
        let child = css.resolve(n, style);
        if !epub && child.subtree_hidden {
            continue;
        }
        if !epub && (tag == "p" || !block_tag(tag)) {
            if !visible(tree, j, css, child).trim().is_empty() {
                return true;
            }
        } else if has_text(tree, j, css, child, epub) {
            return true;
        }
    }
    false
}
impl Anchors {
    /// 预扫描正文中的可见标题和脚注，优先精确元素，再按祖先和后代顺序定位。
    pub fn new(tree: &Markup, root: NodeId, css: &Stylesheet, key: &str, epub: bool) -> Self {
        let mut out = Self::default();
        let prefix = if epub { "epub" } else { "html" };
        for i in tree.elements(root) {
            let n = &tree[i];
            let heading = matches!(name(n), "h1" | "h2" | "h3" | "h4" | "h5" | "h6");
            let note = note_semantic(n, epub);
            if !heading && note.is_none() {
                continue;
            }
            let Some(parent) = inherited(tree, i, css, epub) else {
                continue;
            };
            let style = css.resolve(n, parent);
            if style.subtree_hidden {
                continue;
            }
            let raw = visible(tree, i, css, style);
            let label = if epub { plain(&raw) } else { collapsed(&raw) };
            if heading && !label.is_empty() {
                let ordinal = out.headings.len();
                let identity = if epub {
                    format!("{}-{ordinal}", element_id(n).unwrap_or("heading"))
                } else {
                    format!(
                        "heading-{}-{ordinal}",
                        element_id(n)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("heading-{ordinal}"))
                    )
                };
                let anchor = canonical(prefix, key, &identity);
                if epub && ordinal == 0 {
                    out.start = Some(anchor.clone())
                }
                out.labels.insert(anchor.clone(), label.clone());
                out.headings.insert(i, anchor);
            }
            if let Some(role) = note
                && (!epub || !label.is_empty())
                && has_text(tree, i, css, style, epub)
            {
                let ordinal = out.notes.len();
                let identity = if epub {
                    format!(
                        "note-{role}-{}-{ordinal}",
                        element_id(n).unwrap_or("anonymous")
                    )
                } else {
                    format!(
                        "note-{}-{ordinal}",
                        element_id(n)
                            .map(str::to_owned)
                            .unwrap_or_else(|| format!("note-{ordinal}"))
                    )
                };
                out.notes.insert(i, canonical(prefix, key, &identity));
            }
        }
        let direct = |i| out.headings.get(&i).or_else(|| out.notes.get(&i));
        for i in tree.elements(root) {
            let Some(fragment) = element_id(&tree[i]) else {
                continue;
            };
            if out.targets.contains_key(fragment) {
                continue;
            }
            if let Some(anchor) = direct(i)
                .or_else(|| tree.ancestors(i).find_map(direct))
                .or_else(|| tree.descendants(i).find_map(direct))
            {
                out.targets.insert(fragment.to_owned(), anchor.clone());
            }
        }
        out
    }
}
