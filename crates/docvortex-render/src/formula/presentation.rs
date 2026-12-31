//! EPUB 回读按 MathML 元素类型和上下标的实际位置解释，保留源命令与字面字符的区分。
use super::{FormulaResult, Token, tokens};
use std::{borrow::Cow, collections::HashMap};

/// 用额外的一层空组避免写入器把明确给出的空脚标从树中删掉。
pub(super) fn empty_scripts(source: &str) -> Cow<'_, str> {
    if !source.contains("{}") {
        return Cow::Borrowed(source);
    }
    let mut result = String::new();
    let mut next = 0;
    for (token, range) in tokens(source) {
        if matches!(token, Token::Caret | Token::Underscore)
            && source[range.end..].starts_with("{}")
        {
            result.push_str(&source[next..range.end]);
            result.push_str("{{}}");
            next = range.end + 2;
        }
    }
    if next == 0 {
        return Cow::Borrowed(source);
    }
    result.push_str(&source[next..]);
    Cow::Owned(result)
}

/// 对旧写入器中类型会随记号来源变化的符号，记录每次是命令还是字面量。
fn operators(source: &str) -> HashMap<char, Vec<bool>> {
    let mut map = HashMap::<char, Vec<bool>>::new();
    for (kind, range) in tokens(source) {
        let s = &source[range];
        if matches!(kind, Token::CommandName(_)) {
            let token = match s {
                r"\pm" => '±',
                r"\cdot" => '·',
                r"\partial" => '∂',
                r"\infty" => '∞',
                r"\div" => '÷',
                r"\times" => '×',
                _ => continue,
            };
            map.entry(token).or_default().push(token != '±')
        } else {
            for token in s
                .chars()
                .filter(|x| matches!(x, '±' | '·' | '∂' | '∞' | '÷' | '×'))
            {
                map.entry(token).or_default().push(false)
            }
        }
    }
    map
}

/// 按实际节点范围转换标签名，保留文本转义、属性、显式上下限和嵌套结构。
pub(super) fn presentation(xml: String, source: &str, display: bool) -> FormulaResult<String> {
    let doc = roxmltree::Document::parse(&xml).map_err(|e| e.to_string())?;
    let mut kinds = operators(source);
    let mut changes = vec![];
    for node in doc.descendants().rev().filter(|n| n.is_element()) {
        let tag = node.tag_name().name();
        let name = match tag {
            "mo" | "mi" => {
                let Some(value) = node.text().filter(|s| s.chars().count() == 1) else {
                    continue;
                };
                let Some(operator) = kinds
                    .get_mut(&value.chars().next().unwrap())
                    .and_then(Vec::pop)
                else {
                    continue;
                };
                if operator { "mo" } else { "mi" }
            }
            "munderover" | "munder" | "mover" => {
                let Some(base) = node
                    .first_element_child()
                    .filter(|base| base.attribute("movablelimits") == Some("true"))
                else {
                    continue;
                };
                if display && matches!(base.text(), Some("∑" | "∏")) || source.contains(r"\limits")
                {
                    continue;
                }
                match tag {
                    "munderover" => "msubsup",
                    "mover" => "msup",
                    _ => "msub",
                }
            }
            _ => continue,
        };
        if name != tag {
            let r = node.range();
            changes.push((r.start + 1..r.start + 1 + tag.len(), name));
            changes.push((r.end - 1 - tag.len()..r.end - 1, name));
        }
    }
    if changes.is_empty() {
        return Ok(xml);
    }
    changes.sort_unstable_by_key(|(r, _)| r.start);
    let mut out = String::with_capacity(xml.len());
    let mut from = 0;
    for (r, name) in changes {
        out.push_str(&xml[from..r.start]);
        out.push_str(name);
        from = r.end;
    }
    out.push_str(&xml[from..]);
    Ok(out)
}
