//! PDF 模型文本规范化。公式界定符可跨链接与样式段，替换不改变任何字符偏移。
use crate::markup::{Markup, MarkupNode, ROOT};
use docvortex_schema::RawBlock;
use serde_json::Value;

/// 限定等长的全角英数及协议列出的符号，中文标点、空白和兼容单位保持原字符。
fn mapped(c: char) -> bool {
    matches!(c,'Ａ'..='Ｚ'|'ａ'..='ｚ'|'０'..='９'|'：'|'．'|'／'|'＼'|'－'|'＿'|'％'|'＋'|'＝'|'＠'|'＃'|'＆'|'＊')
}
/// 只在公式外部转换半角。找不到右界时保护余下的全部文字。
fn normalize(s: &str) -> Option<String> {
    if !s.chars().any(mapped) {
        return None;
    }
    let mut result = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    let mut closing = None;
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(&next) = chars.peek()
        {
            if closing == Some(next) {
                closing = None;
                result.extend([c, next]);
                chars.next();
                continue;
            }
            if closing.is_none() && matches!(next, '(' | '[') {
                closing = Some(if next == '(' { ')' } else { ']' });
                result.extend([c, next]);
                chars.next();
                continue;
            }
        }
        result.push(if closing.is_none() && mapped(c) {
            ((c as u32 - 0xfee0) as u8) as char
        } else {
            c
        });
    }
    (result != s).then_some(result)
}
/// 先拼接判定公式边界，再按 Unicode 字符数回填原节点。不可写的段落占用一个哨兵字符。
fn parts<'a>(values: impl Iterator<Item = Option<&'a str>>) -> Option<Vec<String>> {
    let mut lengths = Vec::new();
    let mut source = String::new();
    for v in values {
        let s = v.unwrap_or("\0");
        source.push_str(s);
        lengths.push(s.chars().count())
    }
    let normalized = normalize(&source)?;
    let mut chars = normalized.chars();
    Some(
        lengths
            .into_iter()
            .map(|n| chars.by_ref().take(n).collect())
            .collect(),
    )
}
/// 通过可变引用原地更新文字，代码、公式、未知节点及超链接目标保持原样。
fn spans(values: &mut [Value]) {
    let mut entries = vec![];
    let mut stack = values.iter_mut().rev().collect::<Vec<_>>();
    while let Some(v) = stack.pop() {
        let kind = v.get("type").and_then(Value::as_str);
        let text = kind == Some("text");
        let link = kind == Some("hyperlink");
        match v.get_mut("content") {
            Some(Value::String(s)) if text => entries.push(Some(s)),
            Some(Value::Array(a)) if link => stack.extend(a.iter_mut().rev()),
            _ => entries.push(None),
        }
    }
    if let Some(results) = parts(entries.iter().map(|v| v.as_deref().map(String::as_str))) {
        for (v, s) in entries.into_iter().zip(results) {
            if let Some(original) = v
                && *original != s
            {
                *original = s
            }
        }
    }
}
/// 排除不可见内容、嵌入对象、程序和带公式属性的展示节点。
fn opaque(n: &MarkupNode) -> bool {
    matches!(
        n.name.rsplit(':').next().unwrap_or_default(),
        "eq" | "math"
            | "pre"
            | "code"
            | "script"
            | "style"
            | "svg"
            | "template"
            | "textarea"
            | "object"
            | "embed"
            | "canvas"
            | "iframe"
    ) || matches!(
        n.attr("data-block-type"),
        Some("equation" | "code" | "code_body" | "algorithm" | "algorithm_body")
    ) || n.attrs.contains_key("data-docvortex-latex")
        || n.attrs.contains_key("data-formula-display")
        || n.has_class("docvortex-math")
}
/// 嵌套表格拥有自己的单元作用域。没有实际文字变化时不重写原始 HTML。
fn table(markup: &str) -> Option<String> {
    if !markup.contains("&#") && !markup.chars().any(mapped) {
        return None;
    }
    let mut doc = Markup::parse_explicit(markup);
    let cells = doc
        .elements(ROOT)
        .filter(|&i| matches!(doc[i].name.as_str(), "td" | "th"))
        .collect::<Vec<_>>();
    let mut changed = false;
    for cell in cells {
        if opaque(&doc[cell]) || doc.ancestors(cell).any(|i| opaque(&doc[i])) {
            continue;
        }
        let mut stack = doc[cell].children.iter().rev().copied().collect::<Vec<_>>();
        let mut ids = Vec::new();
        while let Some(i) = stack.pop() {
            let n = &doc[i];
            if n.name == "#text" {
                ids.push(Some(i))
            } else if n.is_element() {
                if opaque(n) || matches!(n.name.as_str(), "table" | "br" | "hr" | "img") {
                    ids.push(None)
                } else {
                    stack.extend(n.children.iter().rev().copied())
                }
            }
        }
        if let Some(values) = parts(ids.iter().map(|id| id.map(|i| doc[i].value.as_str()))) {
            for (id, s) in ids.into_iter().zip(values) {
                if let Some(i) = id
                    && doc[i].value != s
                {
                    doc[i].value = s;
                    changed = true
                }
            }
        }
    }
    changed.then(|| doc.html(ROOT))
}
/// 就地规范化 PDF 原始块中的自然语言载荷，其他格式不自动调用。
pub fn normalize_pdf_model_text(pages: &mut [Vec<RawBlock>]) {
    for block in pages.iter_mut().flatten() {
        let Some(kind) = block.get("type").and_then(Value::as_str) else {
            continue;
        };
        let natural = matches!(
            kind,
            "text"
                | "doc_title"
                | "paragraph_title"
                | "aside_text"
                | "header"
                | "footer"
                | "page_number"
                | "page_footnote"
                | "ref_text"
                | "list"
                | "index"
                | "image_caption"
                | "image_footnote"
                | "table_caption"
                | "table_footnote"
                | "chart_caption"
                | "chart_footnote"
                | "code_caption"
                | "code_footnote"
                | "caption"
                | "footnote"
                | "phonetic"
        );
        let html = matches!(kind, "table" | "table_body");
        match block.get_mut("content") {
            Some(Value::String(s)) if natural => {
                if let Some(t) = normalize(s) {
                    *s = t
                }
            }
            Some(Value::String(s)) if html => {
                if let Some(t) = table(s) {
                    *s = t
                }
            }
            Some(Value::Array(a)) if natural => spans(a),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    /// 不完整公式只保护同一单元内的后续文本，实体和嵌套代码仍按自己的作用域处理。
    fn table_scopes() {
        let source =
            r#"<table><tr><td>Ａ\<b>(Ｂ</b></td><td>&#65313;<code>Ｂ</code></td></tr></table>"#;
        assert_eq!(
            table(source).unwrap(),
            r#"<table><tr><td>A\<b>(Ｂ</b></td><td>A<code>Ｂ</code></td></tr></table>"#
        );
    }
}
