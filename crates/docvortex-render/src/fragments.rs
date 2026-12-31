//! 公共片段操作。编号、目录和可见内容均以行内节点序列为准。
pub use super::markdown::{
    assets::{normalize_image_source, resolve_image_source},
    inline::{render_inline_content, render_internal_link},
};
use docvortex_common::{
    content::inline::{map_text_span_content, slice_inline_spans},
    unicode::{is_decimal, is_digit, is_space},
};
use docvortex_schema::{Block, BlockType, InlineSpan, inline_text, normalize_inline_spans};
use regex::Regex;
use serde::Serialize;
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ListItemKind {
    Unordered,
    Ordered,
    Explicit,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OrderedListStyle {
    Decimal,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ListItem {
    pub marker: Option<String>,
    pub body: Vec<InlineSpan>,
    pub kind: ListItemKind,
    pub value: Option<u32>,
    pub ordered_style: Option<OrderedListStyle>,
    pub leading: String,
    pub separator: String,
}
/// 页码允许数字、罗马数字或单个拉丁字母，长度上限十二个字符。
pub fn looks_like_index_page_token(s: &str) -> bool {
    if s.is_empty() || s.chars().count() > 12 {
        return false;
    }
    s.chars().all(is_digit)
        || s.bytes().all(|b| b"IVXLCDMivxlcdm".contains(&b))
        || (s.len() == 1 && s.as_bytes()[0].is_ascii_alphabetic())
}
/// 截掉最后一个制表符后的可信页码，保留语义样式，剩余制表符改为空格。
pub fn strip_index_page_tail(spans: &[InlineSpan]) -> Vec<InlineSpan> {
    let mut spans = normalize_inline_spans(spans.to_vec());
    let visible = inline_text(&spans);
    let Some((head, tail)) = visible.rsplit_once('\t') else {
        return spans;
    };
    if looks_like_index_page_token(tail.trim_matches(is_space)) {
        spans = slice_inline_spans(&spans, 0, Some(head.chars().count() as isize))
    }
    map_text_span_content(&spans, |s| s.replace('\t', " "))
}
/// 严格校验罗马数字后按减法规则取值，不将畸形大数作为原生列表起点。
fn ordinal(stem: &str) -> Option<(u32, OrderedListStyle)> {
    use OrderedListStyle::*;
    static ROMAN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^M{0,3}(?:CM|CD|D?C{0,3})(?:XC|XL|L?X{0,3})(?:IX|IV|V?I{0,3})$").unwrap()
    });
    if stem.bytes().all(|b| b.is_ascii_digit()) {
        if stem.len() > 7 || stem.len() > 1 && stem.starts_with('0') {
            return None;
        }
        let n = stem.parse().ok()?;
        return (n <= 1_000_000).then_some((n, Decimal));
    }
    let upper = stem.to_ascii_uppercase();
    let capital = upper == stem;
    if ROMAN.is_match(&upper) {
        let mut total = 0;
        let mut previous = 0;
        for b in upper.bytes().rev() {
            let n = match b {
                b'I' => 1,
                b'V' => 5,
                b'X' => 10,
                b'L' => 50,
                b'C' => 100,
                b'D' => 500,
                b'M' => 1000,
                _ => return None,
            };
            if n < previous {
                total -= n
            } else {
                total += n;
                previous = n
            }
        }
        return Some((total, if capital { UpperRoman } else { LowerRoman }));
    }
    if stem.len() == 1 && stem.as_bytes()[0].is_ascii_alphabetic() {
        Some((
            (upper.as_bytes()[0] - b'A' + 1) as u32,
            if capital { UpperAlpha } else { LowerAlpha },
        ))
    } else {
        None
    }
}
/// 依据可见文字识别列表前缀，再按字符坐标切回结构化正文。
pub fn parse_list_item_marker(content: &[InlineSpan]) -> ListItem {
    static MARKER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?P<leading>\s*)(?P<marker>(?P<unordered>[-*+])|(?P<ordered>\d+\.|[A-Za-z]\.|[IVXLCDMivxlcdm]{2,}\.)|(?:\d+\)|\(\d+[.)]|[A-Za-z]\)|[IVXLCDMivxlcdm]{2,}\)|\[[^\]\n]+\]))(?P<sep>\s+)").unwrap()
    });
    let visible = inline_text(content);
    if let Some(c) = MARKER.captures(&visible) {
        let marker = &c["marker"];
        let number = c
            .name("ordered")
            .and_then(|_| ordinal(&marker[..marker.len() - 1]));
        let kind = if c.name("unordered").is_some() {
            ListItemKind::Unordered
        } else if number.is_some() {
            ListItemKind::Ordered
        } else {
            ListItemKind::Explicit
        };
        ListItem {
            marker: Some(marker.into()),
            body: slice_inline_spans(content, c[0].chars().count() as isize, None),
            kind,
            value: number.map(|n| n.0),
            ordered_style: number.map(|n| n.1),
            leading: c["leading"].into(),
            separator: c["sep"].into(),
        }
    } else {
        let len = visible.len() - visible.trim_start_matches([' ', '\t']).len();
        ListItem {
            marker: None,
            body: slice_inline_spans(content, len as isize, None),
            kind: ListItemKind::None,
            value: None,
            ordered_style: None,
            leading: visible[..len].into(),
            separator: String::new(),
        }
    }
}
/// 只识别短横和水平空白组成的 Markdown 项目符号。
pub fn has_markdown_unordered_marker(spans: &[InlineSpan]) -> bool {
    inline_text(spans)
        .trim_start_matches([' ', '\t'])
        .strip_prefix('-')
        .is_some_and(|s| s.starts_with([' ', '\t']))
}
/// 参考列表中带数字前缀的非空直属条目未超过一半时补项目符号。
pub fn reference_list_needs_bullets(block: &Block) -> bool {
    if block.sub_type.as_deref() != Some("ref_text") {
        return false;
    }
    let (mut n, mut numbered) = (0, 0);
    for child in block
        .children()
        .iter()
        .filter(|c| c.kind != BlockType::List)
    {
        let s = inline_text(child.spans());
        let s = s.trim_start_matches(is_space);
        if !s.is_empty() {
            n += 1;
            if s.chars().take(5).any(is_decimal) {
                numbered += 1
            }
        }
    }
    n > 0 && 2 * numbered <= n
}
pub use super::markdown::table::format_embedded_html;
