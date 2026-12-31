//! 简单表格写成 GFM。合并单元格、多段落或非行内容保留原始 HTML。
use super::{assets::prefix_html_image_sources, inline::*};
use crate::LatexDelimitersConfig;
use docvortex_common::{
    assets::{escape_html, unescape_html},
    markup::{Markup, NodeId, ROOT},
    unicode::is_space,
};
use docvortex_schema::InlineStyle::{self, *};
use regex::{Captures, Regex};
use std::sync::LazyLock;

/// 纯文字模式只剔除图片，空容器不产生正文。
pub(super) fn strip_embedded_images(markup: &str) -> String {
    let mut doc = Markup::parse_explicit(markup);
    let images: Vec<_> = doc
        .descendants(ROOT)
        .filter(|&id| doc[id].name == "img")
        .collect();
    if images.is_empty() {
        return markup.into();
    }
    for id in images {
        doc.detach(id)
    }
    if doc.text(ROOT, "", true).is_empty() {
        String::new()
    } else {
        doc.html(ROOT)
    }
}
/// 保留非公式标记与原始拼写，内联公式按调用方定界符替换。
pub fn format_embedded_html(markup: &str, base: &str, d: &LatexDelimitersConfig) -> String {
    static EQ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<eq>(.*?)</eq>").unwrap());
    let prefixed = prefix_html_image_sources(markup, base);
    EQ.replace_all(&prefixed, |c: &Captures| {
        format!(
            " {} ",
            d.inline.wrap(unescape_html(&c[1]).trim_matches(is_space))
        )
    })
    .into_owned()
}
/// 解析表格时同步检测复杂结构，不为确定原样输出的表格继续分配节点。
pub(crate) fn render_html_table(
    markup: &str,
    base: &str,
    d: &LatexDelimitersConfig,
) -> Option<String> {
    static TABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<table[\s/>]").unwrap());
    if !TABLE.is_match(markup) {
        return None;
    }
    let prefixed = prefix_html_image_sources(markup, base);
    let mut table = None;
    let mut head = None;
    let mut head_rows = 0;
    let mut cell = None;
    let mut paragraphs = 0;
    let doc = Markup::parse_while(&prefixed, |doc, id| {
        let node = &doc[id];
        let parent = node.parent.unwrap();
        let name = node.name.as_str();
        if name == "table" {
            return table.replace(id).is_none();
        }
        if !table.is_some_and(|t| parent >= t) {
            return true;
        }
        if cell.is_some_and(|c| parent < c) {
            cell = None
        }
        if cell.is_some() {
            return match name {
                "span" => node.attrs.is_empty(),
                "p" => {
                    paragraphs += 1;
                    paragraphs == 1
                }
                "a" | "b" | "br" | "code" | "em" | "eq" | "i" | "s" | "strong" | "sub" | "sup"
                | "u" => true,
                _ => false,
            };
        }
        match name {
            "thead" if head.is_none() => head = Some(id),
            "tr" if head == Some(parent) => {
                head_rows += 1;
                return head_rows <= 1;
            }
            "th" | "td" => {
                cell = Some(id);
                paragraphs = 0;
                return node.attr("rowspan").is_none() && node.attr("colspan").is_none();
            }
            _ => {}
        }
        true
    });
    let table = table?;
    let converted = doc
        .as_ref()
        .and_then(|doc| convert(doc, table, head_rows > 0, d));
    Some(converted.unwrap_or_else(|| {
        format_embedded_html(&prefixed, "", d)
            .trim_matches(is_space)
            .into()
    }))
}
/// 当首个表头有行时沿用第一行，否则选取首个全为表头单元格的行。
fn convert(doc: &Markup, table: NodeId, thead: bool, d: &LatexDelimitersConfig) -> Option<String> {
    let mut header = thead.then_some(0);
    let mut rows = vec![];
    let mut width = 0;
    for tr in doc.descendants(table).filter(|&id| doc[id].name == "tr") {
        let mut row = vec![];
        let mut all_headers = true;
        for &cell in &doc[tr].children {
            match doc[cell].name.as_str() {
                "th" => {}
                "td" => all_headers = false,
                _ => continue,
            }
            row.push(normalize(&children(doc, cell, &[], d, 0)?.0));
        }
        if row.is_empty() {
            return None;
        }
        if all_headers && header.is_none() {
            header = Some(rows.len())
        }
        width = width.max(row.len());
        rows.push(row);
    }
    if rows.is_empty() {
        return None;
    }
    let line = |mut values: Vec<String>| {
        values.resize(width, String::new());
        format!("| {} |", values.join(" | "))
    };
    let mut output = vec![
        line(rows.remove(header.unwrap_or(0))),
        line(vec!["---".into(); width]),
    ];
    output.extend(rows.into_iter().map(line));
    Some(output.join("\n"))
}
/// 映射可继承的行内文字样式。
fn style(name: &str) -> Option<InlineStyle> {
    Some(match name {
        "b" | "strong" => Bold,
        "em" | "i" => Italic,
        "u" => Underline,
        "s" => Strikethrough,
        "sup" => Superscript,
        "sub" => Subscript,
        _ => return None,
    })
}
/// 处理嵌套格式，并将是否含复杂文字样式传给外层链接。过深时保留原始表格。
fn children(
    doc: &Markup,
    id: NodeId,
    styles: &[InlineStyle],
    d: &LatexDelimitersConfig,
    depth: usize,
) -> Option<(String, bool)> {
    if depth > 128 {
        return None;
    }
    let mut parts = vec![];
    let mut complex = false;
    for &child in &doc[id].children {
        let node = &doc[child];
        let name = node.name.as_str();
        if !node.is_element() {
            let s = escape_entities(&node.value)
                .replace('<', "&lt;")
                .replace('\\', "\\\\")
                .replace('|', "\\|");
            parts.push(styled(&conservative(&s), styles, false));
            complex |= !node.value.is_empty() && requires_html(styles);
            continue;
        }
        let mut active = styles.to_vec();
        if let Some(st) = style(name)
            && !active.contains(&st)
        {
            active.push(st)
        }
        let (rendered, rich) = children(doc, child, &active, d, depth + 1)?;
        complex |= rich;
        parts.push(match name {
            "br" => "<br>".into(),
            "code" => inline_code(&doc.text(child, "", false).replace('|', "\\|")),
            "eq" => {
                let raw = unescape_html(&doc.text(child, "", false));
                let text = raw.trim_matches(is_space);
                if text.is_empty() {
                    String::new()
                } else {
                    d.inline.wrap(&formula_pipes(text))
                }
            }
            "a" => {
                let url = node.attr("href").unwrap_or_default().trim_matches(is_space);
                if url.is_empty() {
                    rendered
                } else if rich {
                    format!(r#"<a href="{}">{rendered}</a>"#, escape_html(url, true))
                } else {
                    let encoded = url
                        .replace('\\', "%5C")
                        .replace(' ', "%20")
                        .replace('(', "%28")
                        .replace(')', "%29")
                        .replace('|', "%7C");
                    format!("[{rendered}]({encoded})")
                }
            }
            _ => rendered,
        })
    }
    Some((join(parts), complex))
}
/// GFM 读表时还会解释反斜杠，公式中的竖线须按已有转义长度进行保护。
fn formula_pipes(s: &str) -> String {
    static PIPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\\*)\|").unwrap());
    PIPE.replace_all(s, |c: &Captures| {
        format!("{}|", "\\".repeat(c[1].len() * 2 + 1))
    })
    .into_owned()
}
/// 仅转义跨片段重新拼出的字符引用，避免对已转义文本再次编码。
fn join(parts: Vec<String>) -> String {
    let joined = parts.concat();
    if parts.len() < 2 || !joined.contains('&') {
        return joined;
    }
    let mut end = 0;
    let ends: Vec<_> = parts
        .iter()
        .map(|v| {
            end += v.len();
            end
        })
        .collect();
    ENTITY
        .replace_all(&joined, |c: &Captures| {
            let m = c.get(0).unwrap();
            if ends[ends.partition_point(|&v| v <= m.start())] < m.end() {
                escape_entities(m.as_str())
            } else {
                m.as_str().to_owned()
            }
        })
        .into_owned()
}
/// 单元格内折叠水平空白和换行，显式换行保留为 br。
fn normalize(s: &str) -> String {
    static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[ \t\r\x0C\x0B]+").unwrap());
    static BREAK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" *\n+ *").unwrap());
    static BR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" *<br> *").unwrap());
    let s = SPACE.replace_all(s, " ");
    let s = BREAK.replace_all(&s, " ");
    BR.replace_all(&s, "<br>").trim_matches(is_space).into()
}
