//! 嵌入 HTML 的白名单与清洗。先处理业务属性、链接及公式，再由 Ammonia 执行 HTML5 安全清洗。
use super::{sanitize_image_source, sanitize_link_url};
use docvortex_common::{
    markup::{Markup, MarkupNode, NodeId, ROOT},
    unicode::{decimal_value, is_space},
};
use regex::Regex;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    sync::LazyLock,
};
pub(crate) const ALLOWED: &[&str] = &[
    "a",
    "b",
    "blockquote",
    "br",
    "caption",
    "code",
    "col",
    "colgroup",
    "div",
    "em",
    "eq",
    "i",
    "img",
    "li",
    "ol",
    "p",
    "pre",
    "s",
    "span",
    "strong",
    "sub",
    "sup",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "tr",
    "u",
    "ul",
];
pub(crate) const ACTIVE: &[&str] = &[
    "audio", "button", "canvas", "embed", "form", "iframe", "input", "math", "noscript", "object",
    "script", "select", "style", "svg", "template", "textarea", "video",
];
pub(crate) const PHRASING: &[&str] = &[
    "a", "b", "code", "em", "i", "p", "s", "span", "strong", "sub", "sup", "u",
];
const STRUCTURE: &[&str] = &["colgroup", "table", "tbody", "tfoot", "thead", "tr"];
const EQ: &str = "docvortex-eq-placeholder";

/// 只识别完整配对、显式换行或自带来源的嵌入内容，避免把普通尖括号当作标记。
pub fn is_supported_html_markup(content: &str) -> bool {
    supports_markup(content, &[], &["br"])
}
/// HTML 和 EPUB 分别传入附加标签和可独立出现的空元素。
pub(crate) fn supports_markup(content: &str, extra: &[&str], void: &[&str]) -> bool {
    if !content.contains('<') || !content.contains('>') {
        return false;
    }
    static TAG: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"<\s*(/)?\s*([A-Za-z][A-Za-z0-9:-]*)\b([^>]*)>").unwrap());
    static SRC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bsrc\s*=").unwrap());
    let mut opens = HashSet::new();
    let mut closes = HashSet::new();
    for token in TAG.captures_iter(content) {
        let name = token[2].to_ascii_lowercase();
        if !ALLOWED.contains(&name.as_str())
            && !ACTIVE.contains(&name.as_str())
            && !extra.contains(&name.as_str())
        {
            continue;
        }
        if token.get(1).is_some() {
            if opens.contains(&name) {
                return true;
            }
            closes.insert(name);
        } else {
            if void.contains(&name.as_str())
                || closes.contains(&name)
                || matches!(name.as_str(), "img" | "embed") && SRC.is_match(&token[3])
            {
                return true;
            }
            opens.insert(name);
        }
    }
    false
}
/// 所有正文通用的非法控制字符替换，不影响制表及换行。
pub(super) fn valid_text(s: &str) -> Cow<'_, str> {
    let forbidden = |c: char| c.is_ascii_control() && !matches!(c, '\t' | '\n' | '\r');
    if s.contains(forbidden) {
        Cow::Owned(s.replace(forbidden, "�"))
    } else {
        Cow::Borrowed(s)
    }
}
/// 限定数字属性的语法、数值和输出形式，拒绝溢出。
fn bounded(s: &str, min: i32, max: i32) -> Option<String> {
    let digits = s.strip_prefix(['+', '-']).unwrap_or(s);
    if digits.is_empty() {
        return None;
    }
    let mut n = 0i32;
    for c in digits.chars() {
        n = n.checked_mul(10)?.checked_add(decimal_value(c)? as i32)?
    }
    if s.starts_with('-') {
        n = -n
    }
    (min..=max).contains(&n).then(|| n.to_string())
}
/// 把原始属性收窄到表格及列表语义需要的数值与作用域。
pub(crate) fn attributes(node: &MarkupNode) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut number = |key: &str, min, max| {
        if let Some(v) = node.attr(key).and_then(|s| bounded(s, min, max)) {
            out.insert(key.to_string(), v);
        }
    };
    match node.name.as_str() {
        "th" | "td" => {
            number("colspan", 1, 1000);
            number("rowspan", 1, 1000);
            if node.name == "th"
                && let Some(v @ ("col" | "colgroup" | "row" | "rowgroup")) = node.attr("scope")
            {
                out.insert("scope".into(), v.into());
            }
        }
        "col" | "colgroup" => number("span", 1, 1000),
        "ol" => number("start", -1_000_000, 1_000_000),
        "li" => number("value", -1_000_000, 1_000_000),
        _ => {}
    }
    out
}
/// 无效链接保留标签文字，无效图片替换成纯文本说明，禁止伪造公式占位元素。
fn prepare(doc: &mut Markup, base: &str) {
    doc.prune(|node| ACTIVE.contains(&node.name.as_str()));
    let mut pending = doc[ROOT].children.clone();
    while let Some(id) = pending.pop() {
        let node = &mut doc[id];
        if !node.is_element() {
            continue;
        }
        match node.name.as_str() {
            "a" => {
                let href = node.attr("href").and_then(sanitize_link_url);
                node.attrs.retain(|k, v| k == "title" && !v.is_empty());
                if let Some(url) = href {
                    node.attrs.insert("href".into(), url);
                } else {
                    node.name = "#root".into()
                }
            }
            "img" => {
                let src = node
                    .attr("src")
                    .and_then(|s| sanitize_image_source(s, base));
                let alt = node.attrs.remove("alt").unwrap_or_default();
                node.attrs.retain(|k, v| k == "title" && !v.is_empty());
                if let Some(s) = src {
                    node.attrs.insert("src".into(), s);
                    node.attrs.insert("alt".into(), alt);
                } else {
                    node.name = "#text".into();
                    node.value = alt;
                    node.attrs.clear()
                }
            }
            EQ => node.name = "#root".into(),
            _ => node.attrs = attributes(node),
        }
        pending.extend(&node.children);
    }
    let mut pending = doc[ROOT].children.clone();
    while let Some(id) = pending.pop() {
        if doc[id].name == "eq" {
            doc[id].name = EQ.into();
            doc.set_text(id, doc.text(id, "", false))
        } else {
            pending.extend(&doc[id].children)
        }
    }
}
/// 按清洗器重新解析的属性再次校验 URL，移除所有未明确列出的属性和协议。
fn cleaner() -> &'static ammonia::Builder<'static> {
    static BUILDER: LazyLock<ammonia::Builder<'static>> = LazyLock::new(|| {
        let mut b = ammonia::Builder::default();
        let attrs: [(&str, &[&str]); 8] = [
            ("a", &["href", "title"]),
            ("col", &["span"]),
            ("colgroup", &["span"]),
            ("img", &["alt", "src", "title"]),
            ("li", &["value"]),
            ("ol", &["start"]),
            ("td", &["colspan", "rowspan"]),
            ("th", &["colspan", "rowspan", "scope"]),
        ];
        b.tags(ALLOWED.iter().copied().chain([EQ]).collect())
            .clean_content_tags(ACTIVE.iter().copied().collect())
            .generic_attributes(HashSet::new())
            .tag_attributes(
                attrs
                    .into_iter()
                    .map(|(name, keys)| (name, keys.iter().copied().collect()))
                    .collect(),
            )
            .link_rel(None)
            .url_schemes(
                ["data", "http", "https", "mailto", "tel"]
                    .into_iter()
                    .collect(),
            )
            .attribute_filter(|tag, attr, value| match (tag, attr) {
                ("a", "href") => sanitize_link_url(value).map(Cow::Owned),
                ("img", "src") => sanitize_image_source(value, "").map(Cow::Owned),
                _ => Some(Cow::Borrowed(value)),
            });
        b
    });
    &BUILDER
}
/// 为孤立条目恢复列表父级，若其落在表格结构内则移到最近表格之前。
fn repair_item(doc: &mut Markup, id: NodeId) {
    let mut parent = doc[id].parent.unwrap();
    if matches!(doc[parent].name.as_str(), "ul" | "ol") {
        return;
    }
    while PHRASING.contains(&doc[parent].name.as_str()) {
        doc.unwrap_element(parent);
        parent = doc[id].parent.unwrap();
    }
    if STRUCTURE.contains(&doc[parent].name.as_str()) {
        let mut boundary = parent;
        while let Some(next) = doc[boundary].parent
            && STRUCTURE.contains(&doc[next].name.as_str())
        {
            boundary = next
        }
        let container = doc[boundary].parent.unwrap();
        let wrapper = doc.append_element(container, "ul");
        doc.relocate(wrapper, container, Some(boundary));
        doc.relocate(id, wrapper, None);
    } else {
        let pos = doc[parent].children.iter().position(|&c| c == id).unwrap();
        doc.wrap_at(parent, pos, "ul");
    }
}
/// 补齐图片替代文本，去除与显式列冲突的跨度，保证列表直接子节点是条目。
fn normalize_models(doc: &mut Markup) {
    let nodes: Vec<_> = doc.descendants(ROOT).collect();
    for &id in &nodes {
        match doc[id].name.as_str() {
            "img" => {
                doc[id].attrs.entry("alt".into()).or_default();
            }
            "colgroup" if doc[id].children.iter().any(|&c| doc[c].name == "col") => {
                doc[id].attrs.remove("span");
            }
            "ul" | "ol" => {
                for pos in 0..doc[id].children.len() {
                    let child = &doc[doc[id].children[pos]];
                    if child.name != "li"
                        && (child.is_element() || !child.value.trim_matches(is_space).is_empty())
                    {
                        doc.wrap_at(id, pos, "li");
                    }
                }
            }
            EQ => doc[id].name = "eq".into(),
            _ => {}
        }
    }
    for id in nodes {
        if doc[id].name == "li" {
            repair_item(doc, id)
        }
    }
}
/// 清理视觉主体内的嵌入 HTML，保留可在后续步骤安全转换的公式纯文本。
pub fn sanitize_html_fragment(markup: &str, base: &str) -> String {
    let mut doc = Markup::parse_explicit(&valid_text(markup));
    prepare(&mut doc, base);
    let cleaned = cleaner().clean(&doc.html(ROOT)).to_string();
    let mut doc = Markup::parse_explicit(&cleaned);
    normalize_models(&mut doc);
    doc.html(ROOT)
}
