//! 将已解析声明按文件中的可见位置登记。禁止执行条件、载入外部宏包或猜测重复定义。
use super::*;
use std::collections::HashMap;

pub(super) struct Definition {
    pub start: usize,
    pub count: usize,
    pub body: String,
    pub conflict: Option<usize>,
}
#[derive(Default)]
pub(super) struct Definitions {
    pub macros: HashMap<String, Definition>,
    pub packages: HashSet<&'static str>,
}
/// 合法目标必须恰好是一个完整的字母命令或星号。
fn name(node: Option<&Node>) -> Option<&str> {
    let mut n = node?;
    if let NodeKind::Group { nodelist, .. } = &n.kind {
        let [item] = nodelist.as_slice() else {
            return None;
        };
        n = item;
    }
    let s = n.macroname()?;
    ((!s.is_empty() && (s == "*" || s.bytes().all(|c| c.is_ascii_alphabetic())))
        && n.latex_verbatim().trim_end().strip_prefix('\\') == Some(s))
    .then_some(s)
}
/// 返回实际分组边界内的字面源码。
fn inner(n: &Node) -> Option<&str> {
    let NodeKind::Group {
        delimiters: (left, right),
        ..
    } = &n.kind
    else {
        return None;
    };
    n.latex_verbatim().strip_prefix(left)?.strip_suffix(right)
}
impl Definitions {
    /// 首个定义生效到首次冲突处。完全相同的有效重复声明可以复用。
    fn define(&mut self, name: &str, n: &Node, mut count: usize, body: &str) {
        if let Some(d) = self.macros.get_mut(name) {
            if body.is_empty() || d.count != count || d.body != body {
                d.conflict.get_or_insert(n.pos);
            }
            return;
        }
        let body = if count == 0
            && body
                .strip_prefix('\\')
                .is_some_and(|s| VOCAB.fonts.contains(s))
        {
            count = 1;
            format!("{body}{{#1}}")
        } else {
            body.to_owned()
        };
        self.macros.insert(
            name.into(),
            Definition {
                start: n.pos + n.len,
                count,
                body,
                conflict: None,
            },
        );
    }
    /// 只登记无选项且已定义语义的宏包简写，可能的命名冲突保留原式。
    fn package(&mut self, n: &Node) {
        let [option, Some(names)] = arguments(n) else {
            return;
        };
        let Some(raw) = inner(names).filter(|s| s.chars().count() <= 1022) else {
            return;
        };
        let packages: HashSet<_> = raw.split(',').map(str::trim).collect();
        for p in ["physics", "siunitx", "ifthen"] {
            if packages.contains(p) {
                self.packages.insert(p);
            }
        }
        if (packages.contains("physics") || packages.contains("siunitx"))
            && self.packages.contains("physics")
            && self.packages.contains("siunitx")
        {
            self.macros.insert(
                "qty".into(),
                Definition {
                    start: n.pos,
                    count: 0,
                    body: String::new(),
                    conflict: Some(n.pos),
                },
            );
        }
        if option.is_some() {
            return;
        }
        if packages.contains("bm") {
            self.define("bm", n, 1, r"\boldsymbol{#1}")
        }
        if packages.contains("bbm") {
            self.define("mathbbm", n, 1, r"\mathbb{#1}")
        }
        if packages.contains("dsfont") {
            self.define("mathds", n, 1, r"\mathbb{#1}")
        }
        if packages.contains("mathtools") {
            self.packages.insert("mathtools");
            self.define("coloneqq", n, 0, ":=")
        }
        if packages.contains("physics") {
            self.define("dv", n, 2, r"\frac{\mathrm{d}#1}{\mathrm{d}#2}");
            self.define("pdv", n, 2, r"\frac{\partial #1}{\partial #2}");
            self.define("abs", n, 1, r"\left|#1\right|");
            self.define("norm", n, 1, r"\left\lVert#1\right\rVert");
        }
    }
    /// 仅连续的零至九个顺序参数和紧邻替换组可用于普通 def。
    fn plain(&mut self, nodes: &[Node], direct: bool) {
        let Some(target) = nodes.get(1).filter(|n| n.is_macro()) else {
            return;
        };
        let Some(name) = name(Some(target)) else {
            return;
        };
        let n = &nodes[0];
        let j = 2 + usize::from(nodes.get(2).is_some_and(Node::is_chars));
        if direct
            && n.macroname() == Some("def")
            && n.pos + n.len == target.pos
            && let Some(group) = nodes.get(j)
            && let Some(body) = inner(group)
            && let Some(signature) = n.source().get(target.pos + target.len..group.pos)
            && signature.len() % 2 == 0
            && "#1#2#3#4#5#6#7#8#9".starts_with(signature)
        {
            self.define(name, group, signature.len() / 2, body);
        } else {
            self.define(name, n, 0, "")
        }
    }
    /// 按语法上下文识别声明和作用域。条件或分组中的改写只登记不确定性。
    pub fn collect(&mut self, nodes: &[Node], mut direct: bool) {
        for (i, n) in nodes.iter().enumerate() {
            if (n.is_group() || n.is_environment())
                && let Some(children) = n.nodelist()
            {
                self.collect(children, false)
            }
            let Some(kind) = n.macroname().filter(|_| n.nodeargd().is_some()) else {
                continue;
            };
            let args = arguments(n);
            let closed = kind == "ifthenelse"
                && self.packages.contains("ifthen")
                && !self.macros.contains_key(kind)
                && args.len() == 3
                && args.iter().all(|a| a.as_ref().is_some_and(Node::is_group));
            if kind.starts_with("if") && !closed || matches!(kind, "begingroup" | "catcode") {
                direct = false
            } else {
                match (kind, args) {
                    (
                        "newcommand" | "renewcommand" | "providecommand",
                        [_, target, arity, default, replacement],
                    ) => {
                        let Some(key) = name(target.as_ref()) else {
                            continue;
                        };
                        let count = arity.as_ref().and_then(inner).unwrap_or("0");
                        if direct
                            && kind != "providecommand"
                            && default.is_none()
                            && count.len() == 1
                            && count.as_bytes()[0].is_ascii_digit()
                            && let Some(body) = replacement.as_ref().and_then(inner)
                        {
                            self.define(key, n, (count.as_bytes()[0] - b'0') as usize, body)
                        } else {
                            self.define(key, n, 0, "")
                        }
                    }
                    ("DeclareMathOperator", [star, target, Some(text)]) => {
                        if let Some(key) = name(target.as_ref()) {
                            let value = if direct && text.is_group() {
                                format!(
                                    "\\operatorname{}{}",
                                    if star.is_some() { "*" } else { "" },
                                    text.latex_verbatim()
                                )
                            } else {
                                String::new()
                            };
                            self.define(key, n, 0, &value)
                        }
                    }
                    ("DeclareMathAlphabet", [target, fonts @ ..]) if fonts.len() == 4 => {
                        if let Some(key) =
                            name(target.as_ref()).filter(|k| !VOCAB.fonts.contains(*k))
                        {
                            let alphabet = direct
                                && fonts
                                    .iter()
                                    .flatten()
                                    .map(Node::latex_verbatim)
                                    .eq(["{OMS}", "{cmsy}", "{m}", "{n}"]);
                            self.define(key, n, 0, if alphabet { r"\mathcal" } else { "" })
                        }
                    }
                    ("DeclarePairedDelimiter", [target, Some(l), Some(r)])
                        if self.packages.contains("mathtools") =>
                    {
                        if let (Some(key), Some(left), Some(right)) =
                            (name(target.as_ref()), inner(l), inner(r))
                        {
                            let body = if direct {
                                format!("{left}#1{right}")
                            } else {
                                String::new()
                            };
                            self.define(key, n, 1, &body)
                        }
                    }
                    ("def" | "let" | "edef" | "gdef" | "xdef", _) => {
                        self.plain(&nodes[i..], direct)
                    }
                    ("usepackage", _) if direct => self.package(n),
                    _ => {}
                }
            }
            for group in args.iter().flatten().filter(|a| a.is_group()) {
                self.collect(group.nodelist().unwrap_or_default(), false)
            }
        }
    }
}
