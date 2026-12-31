//! 固定纸宽导出的单元格流。显式栈保留标签顺序，避免深层标记造成调用栈溢出。
use docvortex_common::markup::{Markup, NodeId};
use docvortex_schema::{
    InlineSpan, InlineStyle, LinkPolicy, normalize_inline_spans, normalize_styles,
    sanitize_hyperlink_target,
};

#[derive(Debug)]
pub(crate) enum Part {
    Text(Vec<InlineSpan>),
    Visual(NodeId),
}
enum Event<'a> {
    Enter(NodeId, Vec<InlineStyle>, bool),
    Line(usize),
    Link(usize, &'a str),
}
/// 将一段行内文字包进合法链接。图片、子表和链接本身保持平级。
fn wrap(parts: &mut Vec<Part>, start: usize, target: &str) {
    let mut pending = Vec::new();
    for part in parts.split_off(start) {
        match part {
            Part::Visual(_) => {
                if !pending.is_empty() {
                    parts.push(link(target, std::mem::take(&mut pending)))
                }
                parts.push(part)
            }
            Part::Text(spans) => pending.extend(spans),
        }
    }
    if !pending.is_empty() {
        parts.push(link(target, pending))
    }
}
/// 链接的内层文字在拼接完成后统一归一化。
fn link(target: &str, spans: Vec<InlineSpan>) -> Part {
    Part::Text(vec![InlineSpan::Hyperlink {
        url: target.into(),
        content: spans,
    }])
}
/// 解析安全的 HTML 行内语义；PDF 采用独立图片布局，可跳过所有视觉节点。
pub(crate) fn parts(tree: &Markup, cell: NodeId, visuals: bool) -> Result<Vec<Part>, String> {
    use InlineStyle::*;
    let mut stack = tree[cell]
        .children
        .iter()
        .rev()
        .map(|&id| Event::Enter(id, vec![], true))
        .collect::<Vec<_>>();
    let mut raw = Vec::new();
    while let Some(event) = stack.pop() {
        let (id, mut styles, mut links) = match event {
            Event::Line(start) => {
                if raw.len() > start
                    && !matches!(raw.last(),Some(Part::Text(spans)) if matches!(spans.last(),Some(InlineSpan::Text{content,..}) if content.ends_with('\n')))
                {
                    raw.push(Part::Text(vec![InlineSpan::text("\n")]))
                }
                continue;
            }
            Event::Link(start, href) => {
                wrap(&mut raw, start, href);
                continue;
            }
            Event::Enter(id, styles, links) => (id, styles, links),
        };
        let node = &tree[id];
        let name = node.name.as_str();
        let span = match name {
            "script" | "style" | "template" | "noscript" => continue,
            "img" | "table" => {
                if visuals {
                    raw.push(Part::Visual(id))
                }
                continue;
            }
            "#text" | "#comment" | "#doctype" | "br" => {
                let content = if name == "br" {
                    "\n".into()
                } else {
                    node.value.clone()
                };
                if content.is_empty() {
                    continue;
                }
                InlineSpan::Text {
                    content,
                    styles: normalize_styles(styles)
                        .map_err(|_| "HTML table cell inline content is invalid")?,
                }
            }
            "eq" => {
                let content = tree.text(id, "", false);
                if content.trim().is_empty() {
                    continue;
                }
                InlineSpan::EquationInline { content }
            }
            "code" => {
                let content = tree.text(id, "", false);
                if content.is_empty() {
                    continue;
                }
                InlineSpan::CodeInline { content }
            }
            _ => {
                let style = match name {
                    "b" | "strong" => Some(Bold),
                    "i" | "em" => Some(Italic),
                    "u" => Some(Underline),
                    "s" | "del" => Some(Strikethrough),
                    "sup" => Some(Superscript),
                    "sub" => Some(Subscript),
                    _ => None,
                };
                if let Some(style) = style
                    && !styles.contains(&style)
                {
                    styles.push(style)
                }
                if name == "a" && links {
                    links = false;
                    if let Some(target) = node
                        .attr("href")
                        .and_then(|value| sanitize_hyperlink_target(value, LinkPolicy::INLINE))
                    {
                        stack.push(Event::Link(raw.len(), target))
                    }
                } else if matches!(
                    name,
                    "address"
                        | "article"
                        | "blockquote"
                        | "div"
                        | "figcaption"
                        | "footer"
                        | "header"
                        | "li"
                        | "p"
                        | "section"
                ) {
                    stack.push(Event::Line(raw.len()))
                }
                stack.extend(
                    node.children
                        .iter()
                        .rev()
                        .map(|&child| Event::Enter(child, styles.clone(), links)),
                );
                continue;
            }
        };
        raw.push(Part::Text(vec![span]))
    }
    let mut out = Vec::new();
    let mut pending = Vec::new();
    for part in raw {
        match part {
            Part::Text(spans) => pending.extend(spans),
            Part::Visual(_) => {
                if !pending.is_empty() {
                    out.push(Part::Text(normalize_inline_spans(std::mem::take(
                        &mut pending,
                    ))))
                }
                out.push(part)
            }
        }
    }
    if !pending.is_empty() {
        out.push(Part::Text(normalize_inline_spans(pending)))
    }
    Ok(out)
}
