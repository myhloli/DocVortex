//! HTML 与 EPUB 共享的有序、无序、参考和混合列表分类。
use crate::fragments::{
    ListItem, ListItemKind as Kind, OrderedListStyle::*, parse_list_item_marker,
    reference_list_needs_bullets,
};
use docvortex_common::unicode::is_space;
use docvortex_schema::{Block, BlockType::List, InlineSpan, inline_text, normalize_inline_spans};
pub(crate) struct ListStyle {
    pub tag: &'static str,
    pub kind: &'static str,
    pub number: Option<char>,
    pub start: Option<u32>,
}
/// 原样保留混合标号。仅在全部条目样式一致时依赖原生有序列表的编号。
pub(crate) fn classify(b: &Block) -> ListStyle {
    let mut style = ListStyle {
        tag: "ul",
        kind: "explicit",
        number: None,
        start: None,
    };
    if reference_list_needs_bullets(b) {
        style.kind = "reference";
        return style;
    }
    let mut items = b
        .children()
        .iter()
        .filter(|c| c.kind != List && !inline_text(c.spans()).trim_matches(is_space).is_empty())
        .map(|c| parse_list_item_marker(c.spans()));
    let Some(first) = items.next() else {
        return style;
    };
    if !items.all(|item| {
        item.kind == first.kind
            && (first.kind != Kind::Ordered || item.ordered_style == first.ordered_style)
    }) {
        return style;
    }
    match first.kind {
        Kind::Ordered => {
            style.tag = "ol";
            style.kind = "ordered";
            style.number = match first.ordered_style {
                Some(LowerAlpha) => Some('a'),
                Some(UpperAlpha) => Some('A'),
                Some(LowerRoman) => Some('i'),
                Some(UpperRoman) => Some('I'),
                _ => None,
            };
            style.start = first.value.filter(|&v| v != 1)
        }
        Kind::Unordered => style.kind = "unordered",
        Kind::None => style.kind = "unmarked",
        Kind::Explicit => {}
    }
    style
}
/// 参考文献补项目符号时保留原始可见编号，原生编号则交给浏览器。
pub(crate) fn content(item: ListItem, kind: &str) -> (Vec<InlineSpan>, Option<String>) {
    if kind == "reference" && item.kind != Kind::Unordered {
        let prefix = format!(
            "{}{}{}",
            item.leading,
            item.marker.unwrap_or_default(),
            item.separator
        );
        if !prefix.is_empty() {
            let mut pieces = vec![InlineSpan::text(prefix)];
            pieces.extend(item.body);
            return (normalize_inline_spans(pieces), None);
        }
        return (item.body, None);
    }
    let show = kind == "explicit" || !matches!(item.kind, Kind::Ordered | Kind::Unordered);
    (item.body, if show { item.marker } else { None })
}
