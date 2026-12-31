//! 分析器使用的原始 Span 构造工具，未声明样式时不写空列表。
use super::inline::{slice_parsed, visible_length};
use crate::unicode::is_space;
use docvortex_schema::{InlineSpan, InlineStyle, Result, inline_text, parse_inline_spans};
use serde_json::{Value, json};

/// 只合并同样式相邻文本，保留原始链接之间的边界。
pub fn append_text_span(out: &mut Vec<Value>, content: &str, styles: &[InlineStyle]) {
    if content.is_empty() {
        return;
    }
    let mut styles = styles.to_owned();
    styles.sort_unstable();
    styles.dedup();
    let styles = json!(styles);
    if let Some(last) = out.last_mut()
        && last["type"] == "text"
        && (last.get("styles") == Some(&styles)
            || last.get("styles").is_none() && styles.as_array().is_some_and(Vec::is_empty))
        && let Some(Value::String(s)) = last.get_mut("content")
    {
        s.push_str(content);
        return;
    }
    let mut span = json!({"type":"text","content":content});
    if !styles.as_array().unwrap().is_empty() {
        span["styles"] = styles;
    }
    out.push(span);
}
/// 从纯文本创建零个或一个节点。
pub fn text_spans(s: &str, styles: &[InlineStyle]) -> Vec<Value> {
    let mut out = vec![];
    append_text_span(&mut out, s, styles);
    out
}
/// 行内公式去除两端空白，保留其余源码。
pub fn append_equation_span(out: &mut Vec<Value>, s: &str) {
    let text = s.trim_matches(is_space);
    if !text.is_empty() {
        out.push(json!({"type":"equation_inline","content":text}));
    }
}
/// 行内代码的空白也属于正文。
pub fn append_code_span(out: &mut Vec<Value>, s: &str) {
    if !s.is_empty() {
        out.push(json!({"type":"code_inline","content":s}));
    }
}
/// 目标为空时保留标签文字，禁止在链接节点中嵌套链接。
pub fn append_hyperlink_span(out: &mut Vec<Value>, mut children: Vec<Value>, url: Option<&str>) {
    let target = url.unwrap_or("").trim_matches(is_space);
    if target.is_empty() {
        extend_inline_spans(out, children);
        return;
    }
    children.retain(|c| c["type"] != "hyperlink");
    if !children.is_empty() {
        out.push(json!({"type":"hyperlink","url":target,"content":children}));
    }
}
/// 用固定的样式顺序合并原始节点序列，非正文节点直接保留。
pub fn extend_inline_spans(out: &mut Vec<Value>, spans: impl IntoIterator<Item = Value>) {
    for span in spans {
        if span["type"] == "text"
            && let Some(s) = span["content"].as_str()
        {
            let styles = span["styles"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str()?.parse().ok())
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            append_text_span(out, s, &styles);
        } else {
            out.push(span);
        }
    }
}
/// 由严格节点生成原始数据，保留链接子节点的完整样式字段。
pub fn raw_spans(spans: &[InlineSpan]) -> Vec<Value> {
    let mut output = vec![];
    for span in spans {
        if let InlineSpan::Text { content, styles } = span {
            append_text_span(&mut output, content, styles);
        } else {
            output.push(json!(span));
        }
    }
    output
}
/// 先验证全部节点，再生成稳定的分析层表示。
pub fn normalize_span_dicts(spans: &[Value]) -> Result<Vec<Value>> {
    Ok(raw_spans(&parse_inline_spans(Value::Array(
        spans.to_vec(),
    ))?))
}
/// 从未严格校验的原始数组提取可见文本，忽略无法解释的节点。
pub fn inline_span_plain_text(spans: &[Value]) -> String {
    let mut out = String::new();
    for span in spans {
        match span["type"].as_str() {
            Some("text" | "code_inline" | "equation_inline") => {
                out.push_str(span["content"].as_str().unwrap_or(""))
            }
            Some("hyperlink") => {
                if let Some(children) = span["content"].as_array() {
                    out.push_str(&inline_span_plain_text(children));
                }
            }
            _ => {}
        }
    }
    out
}
/// 按可见码点截取原始节点，不合并不同来源的链接。
pub fn slice_span_dicts(spans: &[Value], start: isize, end: Option<isize>) -> Result<Vec<Value>> {
    let parsed = parse_inline_spans(Value::Array(spans.to_owned()))?;
    Ok(raw_spans(&slice_parsed(
        &parsed,
        start.max(0) as usize,
        end.map(|n| n.max(0) as usize),
    )))
}
/// 从完整可见文字计算首尾空白范围，保留各子段原有语义。
pub fn strip_span_dicts(spans: &[Value]) -> Result<Vec<Value>> {
    let parsed = parse_inline_spans(Value::Array(spans.to_owned()))?;
    let s = inline_text(&parsed);
    let start = visible_length(&parsed) - s.trim_start_matches(is_space).chars().count();
    let end = s.trim_end_matches(is_space).chars().count();
    Ok(raw_spans(&slice_parsed(&parsed, start, Some(end))))
}
