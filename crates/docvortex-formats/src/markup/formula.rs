//! HTML 和 EPUB 的共同公式来源优先级。只处理明确的静态表示。
use super::*;
use docvortex_common::content::mathml::mathml_to_latex;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Debug, Clone)]
pub struct Formula {
    pub latex: String,
    pub block: bool,
}
pub use docvortex_common::content::tex::strip_formula_delimiters as strip;
/// 仅接受指定的数学脚本 MIME 类型，不运行其中的代码。
pub fn tex_script(n: &MarkupNode) -> bool {
    static SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^math/(?:tex|latex)(?:\s*;\s*mode\s*=\s*display)?$").unwrap()
    });
    name(n) == "script" && attr(n, "type").is_some_and(|s| SCRIPT.is_match(s))
}
/// 计算显式行内、独立展示与类标识的覆盖顺序。
fn display(n: &MarkupNode, inherited: bool) -> bool {
    match attr(n, "data-formula-display")
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "inline" => false,
        "block" => true,
        _ => {
            inherited
                || attr(n, "display").is_some_and(|s| s.eq_ignore_ascii_case("block"))
                || classes(
                    n,
                    &[
                        "display",
                        "katex-display",
                        "math-display",
                        "mathjax-display",
                        "docvortex-math--block",
                    ],
                )
        }
    }
}
/// 数学载体的类标识按完整词折叠英文大小写。
pub fn classes(n: &MarkupNode, keys: &[&str]) -> bool {
    n.attr("class").is_some_and(|s| {
        s.split_whitespace()
            .any(|v| keys.iter().any(|x| v.eq_ignore_ascii_case(x)))
    })
}
/// 检查 Presentation MathML 允许的节点和运算元个数，无法解释的表达式由上层按可见内容处理。
fn presentation(tree: &Markup, id: NodeId) -> Option<String> {
    for i in tree.elements(id) {
        let mut children = tree.child_elements(i);
        match name(&tree[i]) {
            "mi" | "mn" | "mo" | "mtext" | "mspace" => {
                if children.next().is_some() {
                    return None;
                }
            }
            "mfrac" | "mover" | "mroot" | "msub" | "msup" | "munder" => {
                if children.count() != 2 {
                    return None;
                }
            }
            "msubsup" | "munderover" => {
                if children.count() != 3 {
                    return None;
                }
            }
            "semantics" => {
                if matches!(
                    name(&tree[children.next()?]),
                    "annotation" | "annotation-xml"
                ) {
                    return None;
                }
            }
            "annotation" | "annotation-xml" | "math" | "mfenced" | "mlabeledtr" | "mpadded"
            | "mphantom" | "mrow" | "msqrt" | "mstyle" | "mtable" | "mtd" | "mtr" => (),
            _ => return None,
        }
    }
    let mut math = Markup::empty();
    let root = math.import(ROOT, tree, id);
    for i in math.elements(root).collect::<Vec<_>>() {
        math[i].name = name(&math[i]).to_owned();
        math[i]
            .attrs
            .retain(|k, _| !k.contains(':') && k != "xmlns");
    }
    let source = math.html(root);
    let xml = roxmltree::Document::parse(&source).ok()?;
    let value = mathml_to_latex(xml.root_element())?;
    usable(&value)
}
/// 清理空公式和外部分隔符，返回独立文本。
fn usable(s: &str) -> Option<String> {
    let latex = strip(s);
    (!latex.is_empty()).then(|| latex.to_owned())
}
/// 查找可信公式来源，优先协议属性，然后依次匹配注释、TeX 脚本、普通属性及 MathML。
pub fn extract(tree: &Markup, id: NodeId) -> Option<Formula> {
    let node = &tree[id];
    let block = display(node, false);
    let mut annotation = None;
    let mut script = None;
    let mut script_display = None;
    let mut data = None;
    let mut alt = None;
    let mut math = None;
    for i in tree.elements(id) {
        let n = &tree[i];
        if let Some(latex) = n.attr("data-docvortex-latex").and_then(usable) {
            return Some(Formula { latex, block });
        }
        match name(n) {
            "annotation"
                if annotation.is_none()
                    && matches!(
                        attr(n, "encoding")
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .as_str(),
                        "application/tex"
                            | "application/x-latex"
                            | "application/x-tex"
                            | "text/latex"
                            | "text/tex"
                    ) =>
            {
                annotation = usable(&tree.raw_text(i))
            }
            "script" if script.is_none() && tex_script(n) => {
                script_display.get_or_insert_with(|| {
                    n.attr("type")
                        .unwrap_or("")
                        .to_ascii_lowercase()
                        .split_whitespace()
                        .collect::<String>()
                        .contains("mode=display")
                });
                script = usable(&tree.raw_text(i))
            }
            "math" => {
                math.get_or_insert(i);
                if alt.is_none() {
                    alt = n.attr("alttext").and_then(usable)
                }
            }
            _ => (),
        }
        if data.is_none() {
            data = ["data-tex", "data-expr"]
                .into_iter()
                .find_map(|key| n.attr(key).and_then(usable))
        }
    }
    if let Some(latex) = annotation {
        return Some(Formula { latex, block });
    }
    if let Some(latex) = script {
        return Some(Formula {
            latex,
            block: block || script_display.unwrap_or(false),
        });
    }
    let text = || {
        classes(node, &["docvortex-math"])
            .then(|| tree.raw_text(id))
            .and_then(|s| usable(&s))
    };
    if let Some(latex) = data.or_else(text).or(alt) {
        return Some(Formula { latex, block });
    }
    let i = math?;
    Some(Formula {
        latex: presentation(tree, i)?,
        block: display(&tree[i], block),
    })
}
