//! 语义节点按可见 Unicode 码点定位，裁剪和换行时保持样式、公式及链接边界。
use super::text::resolve_text_line_boundary;
use crate::unicode::is_space;
use docvortex_schema::{InlineSpan, inline_text, push_inline};
pub use docvortex_schema::{inline_text as inline_plain_text, normalize_inline_spans};

/// 获取首尾的可编辑文字叶子，不能越过代码或公式。
fn edge_text(spans: &mut [InlineSpan], last: bool) -> Option<&mut String> {
    let span = if last {
        spans.last_mut()
    } else {
        spans.first_mut()
    }?;
    match span {
        InlineSpan::Text { content, .. } => Some(content),
        InlineSpan::Hyperlink { content, .. } => edge_text(content, last),
        _ => None,
    }
}
/// 清除已被裁空的文字和链接，代码和公式保持原样。
fn drop_empty(spans: &mut Vec<InlineSpan>) {
    spans.retain_mut(|span| match span {
        InlineSpan::Text { content, .. } => !content.is_empty(),
        InlineSpan::Hyperlink { content, .. } => {
            drop_empty(content);
            !content.is_empty()
        }
        _ => true,
    });
}

/// 删除行内序列首尾可编辑文字的空白。
pub fn strip_inline_spans(spans: &[InlineSpan]) -> Vec<InlineSpan> {
    let mut spans = normalize_inline_spans(spans.to_vec());
    if let Some(text) = edge_text(&mut spans, false) {
        text.drain(..text.len() - text.trim_start_matches(is_space).len());
    }
    if let Some(text) = edge_text(&mut spans, true) {
        text.truncate(text.trim_end_matches(is_space).len());
    }
    drop_empty(&mut spans);
    spans
}

/// 替换为无样式单一文本，空内容返回无节点。
pub fn replace_inline_text(_spans: &[InlineSpan], text: &str) -> Vec<InlineSpan> {
    if text.is_empty() {
        vec![]
    } else {
        vec![InlineSpan::text(text)]
    }
}

/// 按码点计算可见长度，不计入链接地址与行内语义标记。
pub fn visible_length(spans: &[InlineSpan]) -> usize {
    spans
        .iter()
        .map(|s| match s {
            InlineSpan::Hyperlink { content, .. } => visible_length(content),
            _ => s.value().unwrap().chars().count(),
        })
        .sum()
}

/// 提取单个节点的可见子区间，局部公式若只剩空白则删除。
fn slice_one(span: &InlineSpan, start: usize, end: usize) -> Option<InlineSpan> {
    let part = |s: &str| s.chars().skip(start).take(end - start).collect::<String>();
    match span {
        InlineSpan::Text { content, styles } => Some(InlineSpan::Text {
            content: part(content),
            styles: styles.clone(),
        }),
        InlineSpan::EquationInline { content } => {
            let content = part(content);
            (!content.trim_matches(is_space).is_empty())
                .then_some(InlineSpan::EquationInline { content })
        }
        InlineSpan::CodeInline { content } => Some(InlineSpan::CodeInline {
            content: part(content),
        }),
        InlineSpan::Hyperlink { url, content } => {
            let children = slice_parsed(content, start, Some(end));
            let content = normalize_inline_spans(children);
            (!content.is_empty()).then(|| InlineSpan::Hyperlink {
                url: url.clone(),
                content,
            })
        }
    }
}
/// 在原始节点范围内切片，按调用方语义决定是否合并同目标的相邻链接。
pub(super) fn slice_parsed(
    spans: &[InlineSpan],
    start: usize,
    end: Option<usize>,
) -> Vec<InlineSpan> {
    let end = end.unwrap_or(usize::MAX);
    if start >= end {
        return vec![];
    }
    let mut out = vec![];
    let mut cursor = 0;
    for span in spans {
        let next = cursor + visible_length(std::slice::from_ref(span));
        let (a, b) = (start.max(cursor), end.min(next));
        if a < b
            && let Some(slice) = slice_one(span, a - cursor, b - cursor)
        {
            out.push(slice);
        }
        cursor = next;
        if cursor >= end {
            break;
        }
    }
    out
}

/// 按可见字符区间裁剪，负偏移按零处理，保留样式和链接。
pub fn slice_inline_spans(
    spans: &[InlineSpan],
    start: isize,
    end: Option<isize>,
) -> Vec<InlineSpan> {
    let source = normalize_inline_spans(spans.to_vec());
    normalize_inline_spans(slice_parsed(
        &source,
        start.max(0) as usize,
        end.map(|e| e.max(0) as usize),
    ))
}

/// 仅改写文字叶子并在改写后重新合并可相邻的节点。
fn map_owned(
    spans: Vec<InlineSpan>,
    transform: &mut impl FnMut(&str) -> String,
) -> Vec<InlineSpan> {
    let mut out = Vec::with_capacity(spans.len());
    for span in normalize_inline_spans(spans) {
        let next = match span {
            InlineSpan::Text { content, styles } => {
                let content = transform(&content);
                if content.is_empty() {
                    continue;
                }
                InlineSpan::Text { content, styles }
            }
            InlineSpan::Hyperlink { url, content } => {
                let content = map_owned(content, transform);
                if content.is_empty() {
                    continue;
                }
                InlineSpan::Hyperlink { url, content }
            }
            other => other,
        };
        push_inline(&mut out, next);
    }
    out
}
/// 递归变换文字，公式、代码和 URL 不参与变换。
pub fn map_text_span_content(
    spans: &[InlineSpan],
    mut transform: impl FnMut(&str) -> String,
) -> Vec<InlineSpan> {
    map_owned(spans.to_vec(), &mut transform)
}

/// 仅处理真实的段落接缝，上一段末尾的断词符由其原文字叶子移除。
fn join(previous: &mut Vec<InlineSpan>, current: &mut [InlineSpan]) {
    let a = inline_text(previous);
    let b = inline_text(current);
    let p = a.trim_end_matches(is_space);
    let n = b.trim_start_matches(is_space);
    if p.is_empty() || n.is_empty() {
        return;
    }
    let (processed, sep) = resolve_text_line_boundary(p, n);
    if let Some(text) = edge_text(previous, true) {
        text.truncate(text.trim_end_matches(is_space).len());
        if processed.len() < p.len() && text.ends_with(&p[processed.len()..]) {
            text.pop();
        }
    }
    if let Some(text) = edge_text(current, false) {
        text.drain(..text.len() - text.trim_start_matches(is_space).len());
    }
    if !sep.is_empty() {
        previous.push(InlineSpan::text(sep));
    }
}

/// 合并物理段落，跨链接的裁剪只影响边界文字，已处理节点不重复归并。
pub fn join_inline_spans<T: AsRef<[InlineSpan]>>(
    groups: impl IntoIterator<Item = T>,
) -> Vec<InlineSpan> {
    let mut out = Vec::new();
    for group in groups {
        let mut next = normalize_inline_spans(group.as_ref().to_vec());
        if next.is_empty() {
            continue;
        }
        let start = out.len().saturating_sub(2);
        if !out.is_empty() {
            join(&mut out, &mut next);
        }
        let mut boundary = out.split_off(start);
        boundary.append(&mut next);
        drop_empty(&mut boundary);
        out.extend(normalize_inline_spans(boundary));
    }
    out
}
