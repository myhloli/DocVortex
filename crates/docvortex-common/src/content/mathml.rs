//! Presentation MathML 到基线 LaTeX 表达。保留输入文件声明的 TeX 注解优先级。
use super::text::normalize_formula_tag_content;
use crate::unicode::is_space;
use regex::Regex;
use roxmltree::Node;
use serde::Deserialize;
use std::{collections::HashMap, sync::LazyLock};

#[derive(Deserialize)]
struct Tokens {
    operators: HashMap<String, String>,
    greek: HashMap<String, String>,
    escapes: HashMap<char, String>,
}
// 固定版 content/mathml.py 的字符对照数据，避免扩展翻译集改变既有正文。
static TOKENS: LazyLock<Tokens> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../resources/math/mathml-tokens.json"
    ))
    .unwrap()
});

/// 将普通文字中的 TeX 定界符转义，数学标识符按原协议保留单个反斜杠符号。
fn escape(value: &str, math: bool) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if math && let Some(s) = TOKENS.escapes.get(&c) {
            out.push_str(s);
            continue;
        }
        if !math && "#$%&_{}".contains(c) {
            out.push('\\')
        }
        out.push(c);
    }
    out
}
/// 识别 Word 单行公式末尾编号，不让编号变成矩阵内容。
fn tag_number(value: &str) -> Option<String> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\\#\s*\(([^()]*)\)\s*$").unwrap());
    let m = TAG.captures(value)?;
    let formula = value[..m.get(0)?.start()].trim_end_matches(is_space);
    let tag = normalize_formula_tag_content(&m[1]);
    (!formula.is_empty() && !tag.is_empty()).then(|| format!(r"{formula}\tag{{{tag}}}"))
}
/// 区分原始 TeX 注解与演示或内容型 MathML 的附加说明。
fn tex_annotation(n: Node<'_, '_>) -> bool {
    n.tag_name().name() == "annotation"
        && n.attribute("encoding")
            .is_some_and(|s| s.to_ascii_lowercase().contains("tex"))
}
/// 按 XML 节点类型转换，不将未知容器的标签当作数学命令。
fn convert(node: Node<'_, '_>, depth: usize) -> Option<String> {
    if depth > 256 {
        return None;
    }
    let name = node.tag_name().name();
    let text = node.text().unwrap_or_default().trim_matches(is_space);
    let children = node.children().filter(Node::is_element).collect::<Vec<_>>();
    if name == "semantics" {
        return match children.first() {
            Some(n) if !matches!(n.tag_name().name(), "annotation" | "annotation-xml") => {
                convert(*n, depth + 1)
            }
            _ => Some(String::new()),
        };
    }
    let args = children
        .iter()
        .filter(|n| name != "mtable" || matches!(n.tag_name().name(), "mtr" | "mlabeledtr"))
        .map(|n| convert(*n, depth + 1))
        .collect::<Option<Vec<_>>>()?;
    let arg = |i: usize| args[i].as_str();
    Some(match name {
        "math" | "mrow" | "mstyle" | "mpadded" | "mphantom" | "mtd" => args.concat(),
        "mi" | "mn" => TOKENS
            .greek
            .get(text)
            .cloned()
            .unwrap_or_else(|| escape(text, true)),
        "mo" => TOKENS
            .operators
            .get(text)
            .cloned()
            .unwrap_or_else(|| escape(text, true)),
        "mtext" => format!(r"\text{{{}}}", escape(text, false)),
        "mspace" => r"\,".into(),
        "mfrac" if args.len() >= 2 => format!(r"\frac{{{}}}{{{}}}", arg(0), arg(1)),
        "msqrt" => format!(r"\sqrt{{{}}}", args.concat()),
        "mroot" if args.len() >= 2 => format!(r"\sqrt[{}]{{{}}}", arg(1), arg(0)),
        "msup" if args.len() >= 2 => format!("{{{}}}^{{{}}}", arg(0), arg(1)),
        "msub" if args.len() >= 2 => format!("{{{}}}_{{{}}}", arg(0), arg(1)),
        "msubsup" if args.len() >= 3 => format!("{{{}}}_{{{}}}^{{{}}}", arg(0), arg(1), arg(2)),
        "mover" if args.len() >= 2 => format!(r"\overset{{{}}}{{{}}}", arg(1), arg(0)),
        "munder" if args.len() >= 2 => format!(r"\underset{{{}}}{{{}}}", arg(1), arg(0)),
        "munderover" if args.len() >= 3 => format!(
            r"\underset{{{}}}{{\overset{{{}}}{{{}}}}}",
            arg(1),
            arg(2),
            arg(0)
        ),
        "mfenced" => {
            let sep = node
                .attribute("separators")
                .and_then(|s| s.chars().next())
                .unwrap_or(',');
            format!(
                r"\left{}{}\right{}",
                node.attribute("open").unwrap_or("("),
                args.join(&sep.to_string()),
                node.attribute("close").unwrap_or(")")
            )
        }
        "mtable" => {
            if args.len() == 1
                && let Some(s) = tag_number(arg(0))
            {
                return Some(s);
            }
            format!(r"\begin{{matrix}}{}\end{{matrix}}", args.join(r" \\ "))
        }
        "mtr" | "mlabeledtr" => args.join(" & "),
        "annotation" if tex_annotation(node) => text.into(),
        _ => {
            let s = args.concat();
            if s.is_empty() { text.into() } else { s }
        }
    })
}
/// 从 XML 文档的任意公式子树读取可见算式。禁止另存已转换公式的原文副本。
pub fn mathml_to_latex(root: Node<'_, '_>) -> Option<String> {
    if let Some(s) = root
        .descendants()
        .filter(|&n| n.is_element() && tex_annotation(n))
        .filter_map(|n| n.text())
        .map(|s| s.trim_matches(is_space))
        .find(|s| !s.is_empty())
    {
        return Some(s.into());
    }
    let value = convert(root, 0)?;
    let value = value.trim_matches(is_space);
    tag_number(value).or_else(|| (!value.is_empty()).then(|| value.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 验证注解优先级、单行编号与普通数学保留字符。
    #[test]
    fn annotation_and_label() {
        let test = |s: &str| {
            mathml_to_latex(roxmltree::Document::parse(s).unwrap().root_element()).unwrap()
        };
        assert_eq!(
            test(
                "<math><semantics><mi>α</mi><annotation encoding='application/x-tex'>x^2</annotation></semantics></math>"
            ),
            "x^2"
        );
        assert_eq!(
            test(
                "<math><mtable><mtr><mtd><mi>a_b</mi><mo>#</mo><mn>(３)</mn></mtd></mtr></mtable></math>"
            ),
            r"a\_b\tag{3}"
        );
    }
}
