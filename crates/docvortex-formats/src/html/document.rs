//! 解码和文档级来源规则。禁用脚本和外部加载。
use super::*;
use encoding_rs::Encoding;
use regex::Regex;
use std::{borrow::Cow, sync::LazyLock};

/// 只读声明检测使用有界前缀。脚本和注释中的示例标记不改变编码。
fn declared(bytes: &[u8]) -> Option<&'static Encoding> {
    static XML: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?is)^<\?xml\b[^>]*\bencoding\s*=\s*['"]?([\w.-]+)"#).unwrap()
    });
    static META: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\bcharset\s*=\s*['"]?([\w.-]+)"#).unwrap());
    let prefix = &bytes[..4096.min(bytes.len())];
    let text = String::from_utf8_lossy(prefix);
    if let Some(cap) = XML.captures(&text) {
        return Encoding::for_label(cap[1].as_bytes());
    }
    if !prefix
        .windows(7)
        .any(|x| x.eq_ignore_ascii_case(b"charset"))
    {
        return None;
    }
    let doc = Markup::parse_document(&text);
    for i in doc.elements(ROOT).filter(|&i| name(&doc[i]) == "meta") {
        if let Some(value) = attr(&doc[i], "charset") {
            return Encoding::for_label(value.as_bytes());
        }
        if attr(&doc[i], "http-equiv").is_some_and(|v| v.eq_ignore_ascii_case("content-type"))
            && let Some(c) = META.captures(doc[i].attr("content").unwrap_or(""))
        {
            return Encoding::for_label(c[1].as_bytes());
        }
    }
    None
}
/// 字节序标记和调用方声明优先，未声明且不满足 UTF-8 才走旧 HTML 兼容编码。
fn decode<'a>(bytes: &'a [u8], context: Option<&HtmlSourceContext>) -> Cow<'a, str> {
    let transport = context
        .and_then(|v| v.transport_encoding.as_ref())
        .and_then(|s| Encoding::for_label(s.as_bytes()));
    // 参照解析器至少查看四字节才探测字节序。只有两三字节的标记仍按旧单字节编码处理。
    if bytes.len() < 4 && transport.is_none() && Encoding::for_bom(bytes).is_some() {
        return Cow::Owned(bytes.iter().copied().map(char::from).collect());
    }
    if bytes.starts_with(b"\x00\x00\xfe\xff") || bytes.starts_with(b"\xff\xfe\x00\x00") {
        // 固定版的 UTF-32 转码路径还识别首个正文码点前的同序标记。孤立的 U+FEFF 是内容。
        let mut rest = &bytes[4..];
        if rest.len() >= 8 && rest.starts_with(&bytes[..4]) {
            rest = &rest[4..];
        }
        return Cow::Owned(
            rest.as_chunks::<4>()
                .0
                .iter()
                .map(|&raw| {
                    let c = if bytes[0] == 0 {
                        u32::from_be_bytes(raw)
                    } else {
                        u32::from_le_bytes(raw)
                    };
                    char::from_u32(c).unwrap_or(char::REPLACEMENT_CHARACTER)
                })
                .collect(),
        );
    }
    if let Some(encoding) = transport
        .or_else(|| Encoding::for_bom(bytes).map(|v| v.0))
        .or_else(|| declared(bytes))
    {
        return encoding.decode_with_bom_removal(bytes).0;
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => Cow::Owned(bytes.iter().copied().map(char::from).collect()),
    }
}
/// 只计算对应元素和注释的节点，文本节点不额外消耗元素数。
pub(super) fn parse(bytes: &[u8], context: Option<&HtmlSourceContext>) -> Result<Markup> {
    let size = limit("html.document.MAX_HTML_BYTES", 128 * 1024 * 1024);
    if bytes.len() > size {
        return Err(too_large(format!(
            "HTML resource limit exceeded: max_html_bytes={size}"
        )));
    }
    let text = decode(bytes, context);
    if text.trim_ascii().is_empty() && !bytes.trim_ascii().is_empty() {
        return Err(DocumentError::format(
            HtmlParseError,
            "Malformed HTML document: Document is empty",
        ));
    }
    let tree = Markup::parse_document(&text);
    let nodes = limit("html.document.MAX_HTML_NODES", 2_000_000);
    let depth = limit("html.document.MAX_HTML_DEPTH", 256);
    let mut pending = vec![(
        tree.find(ROOT, "html").ok_or_else(|| {
            DocumentError::format(HtmlParseError, "Malformed HTML document: Document is empty")
        })?,
        1,
    )];
    let mut count = 0;
    while let Some((i, d)) = pending.pop() {
        let n = &tree[i];
        if n.name == "#text" {
            continue;
        }
        count += 1;
        if count > nodes {
            return Err(too_large(format!(
                "HTML resource limit exceeded: max_html_nodes={nodes}"
            )));
        }
        if !n.is_element() {
            continue;
        }
        if d > depth {
            return Err(too_large(format!(
                "HTML resource limit exceeded: max_html_depth={depth}"
            )));
        }
        pending.extend(n.children.iter().map(|&c| (c, d + 1)));
    }
    Ok(tree)
}

pub(super) struct Document {
    pub tree: Markup,
    pub body: NodeId,
    pub title: Option<String>,
    pub base: Option<String>,
    pub styles: Vec<StyleSource>,
}
pub(super) enum StyleSource {
    Inline(String),
    Link(String),
}
/// 交互和脚本子树不投影到普通网页。
fn active(n: &MarkupNode) -> bool {
    matches!(
        name(n),
        "applet"
            | "audio"
            | "button"
            | "canvas"
            | "embed"
            | "form"
            | "iframe"
            | "input"
            | "object"
            | "script"
            | "select"
            | "style"
            | "template"
            | "textarea"
            | "video"
    )
}
/// 从页面头部声明中移除标题边缘重复的站点名称。
fn title(head: Option<String>, og: Option<String>, site: Option<String>) -> Option<String> {
    let text = og.or(head)?;
    let mut s = text.trim();
    if let Some(site) = site {
        let key = s.to_lowercase();
        let lower = site.to_lowercase();
        for separator in [" - ", " | ", " · ", " — ", " _ "] {
            let edge = site.chars().count() + separator.chars().count();
            if key.ends_with(&format!("{separator}{lower}")) {
                let end = s.char_indices().rev().nth(edge - 1).map_or(0, |p| p.0);
                s = s[..end].trim();
                break;
            }
            if key.starts_with(&format!("{lower}{separator}")) {
                s = s.char_indices().nth(edge).map_or("", |p| s[p.0..].trim());
                break;
            }
        }
    }
    (!s.is_empty()).then(|| collapsed(s))
}
/// 在删除不可投影节点之前收集来源、公式、标题与可见样式表。
pub(super) fn prepare(mut tree: Markup) -> Document {
    let (mut head, mut og, mut site, mut base) = (None, None, None, None);
    let mut styles = vec![];
    for i in tree.elements(ROOT) {
        let n = &tree[i];
        let tag = name(n);
        if matches!(tag, "style" | "link" | "base") && tree.ancestors(i).any(|p| active(&tree[p])) {
            continue;
        }
        match tag {
            "style" => styles.push(StyleSource::Inline(tree.raw_text(i))),
            "link"
                if n.attr("rel").is_some_and(|s| {
                    s.split_whitespace()
                        .any(|s| s.eq_ignore_ascii_case("stylesheet"))
                }) =>
            {
                if let Some(href) = attr(n, "href") {
                    styles.push(StyleSource::Link(href.into()))
                }
            }
            "base" if base.is_none() => base = attr(n, "href").map(str::to_owned),
            "title" if head.is_none() => {
                let s = collapsed(&tree.raw_text(i));
                if !s.is_empty() {
                    head = Some(s)
                }
            }
            "meta" => {
                let label = attr(n, "property")
                    .or_else(|| attr(n, "name"))
                    .unwrap_or_default();
                if let Some(s) = attr(n, "content") {
                    if og.is_none() && label.eq_ignore_ascii_case("og:title") {
                        og = Some(s.into())
                    }
                    if site.is_none() && label.eq_ignore_ascii_case("og:site_name") {
                        site = Some(s.into())
                    }
                }
            }
            _ => (),
        }
    }
    normalize(&mut tree);
    tree.prune(|n| n.name == "#comment" || active(n));
    let body = tree.find(ROOT, "body").unwrap_or(ROOT);
    Document {
        tree,
        body,
        title: title(head, og, site),
        base,
        styles,
    }
}
/// 具有渲染器来源、明确公式属性或 MathML 节点的元素可直接投影。
fn carrier(n: &MarkupNode) -> bool {
    name(n) == "math"
        || formula::tex_script(n)
        || ["data-docvortex-latex", "data-tex", "data-expr"]
            .iter()
            .any(|k| attr(n, k).is_some())
        || formula::classes(n, &["katex", "mathjax", "docvortex-math"])
}
/// 唯一公式外有文本、图像或另一个独立公式时，必须逐子节点保留原内容。
fn single(tree: &Markup, id: NodeId) -> bool {
    let mut pending = tree[id].children.clone();
    let mut found = false;
    while let Some(i) = pending.pop() {
        let n = &tree[i];
        if carrier(n) {
            if found {
                return false;
            }
            found = true;
            continue;
        }
        if (n.name == "#text" && !n.value.trim().is_empty())
            || matches!(
                name(n),
                "audio"
                    | "br"
                    | "canvas"
                    | "figure"
                    | "hr"
                    | "iframe"
                    | "image"
                    | "img"
                    | "object"
                    | "svg"
                    | "table"
                    | "video"
            )
        {
            return false;
        }
        pending.extend_from_slice(&n.children)
    }
    found
}
/// 保留 AsciiMath 字面内容，把有明确信息的 TeX 和 MathML 统一成无可执行内容的数学节点。
fn normalize(tree: &mut Markup) {
    static ASCII: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^math/asciimath(?:\s*;.*)?$").unwrap());
    for i in tree
        .elements(ROOT)
        .filter(|&i| name(&tree[i]) == "script")
        .collect::<Vec<_>>()
    {
        if attr(&tree[i], "type").is_some_and(|s| ASCII.is_match(s)) {
            let text = tree.raw_text(i);
            if !text.trim().is_empty() {
                tree[i].name = "span".into();
                tree[i].attrs.clear();
                tree[i]
                    .attrs
                    .insert("class".into(), "docvortex-formula-fallback".into());
                tree.set_text(i, text.trim());
            }
        }
    }
    let mut pending = tree[ROOT].children.clone();
    while let Some(i) = pending.pop() {
        let n = &tree[i];
        if !n.is_element() {
            continue;
        }
        if (carrier(n) || formula::classes(n, &["formula", "math", "tex"]) && single(tree, i))
            && let Some(f) = formula::extract(tree, i)
        {
            let equation = attr(n, "data-block-type") == Some("equation");
            tree.clear_children(i);
            tree[i].name = "math".into();
            let attrs = &mut tree[i].attrs;
            attrs.retain(|k, _| matches!(k.as_str(), "hidden" | "aria-hidden" | "style" | "class"));
            attrs.insert("data-docvortex-latex".into(), f.latex);
            attrs.insert(
                "data-formula-display".into(),
                if f.block { "block" } else { "inline" }.into(),
            );
            if f.block {
                attrs.insert("display".into(), "block".into());
            }
            if equation {
                attrs.insert("data-block-type".into(), "equation".into());
            }
            continue;
        }
        if name(n) == "noscript" {
            tree[i].name = "div".into()
        }
        pending.extend_from_slice(&tree[i].children)
    }
}
