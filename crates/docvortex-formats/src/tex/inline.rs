//! 从 LatexWalker 节点投影行内语义，不把无法解释的命令当正文丢弃。
use super::*;
use InlineStyle::*;
use docvortex_schema::{LinkPolicy, sanitize_hyperlink_target};
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy)]
pub(super) enum Part<'a> {
    Text(&'a str),
    Parsed(&'a Node),
}
impl<'a> Part<'a> {
    /// 取原始字面量，保留未识别命令的完整参数。
    fn raw(self) -> &'a str {
        match self {
            Self::Text(s) => s,
            Self::Parsed(n) => n.latex_verbatim(),
        }
    }
    /// 仅普通字符节点和已划分段落的文本可按空白处理。
    pub(super) fn text(self) -> Option<&'a str> {
        match self {
            Self::Text(s) => Some(s),
            Self::Parsed(n) => n.chars(),
        }
    }
    /// 分组用于判定未知命令是否有可安全保留的尾随参数。
    fn group(self) -> Option<&'a Node> {
        match self {
            Self::Parsed(n) if n.is_group() => Some(n),
            _ => None,
        }
    }
}
/// 用解析器检查单一完整的可选参数，避免未配对括号吞掉后文。
fn optional_group(parts: &[Part<'_>]) -> bool {
    if parts.get(1).and_then(|p| p.group()).is_none() {
        return false;
    }
    let Some(text) = parts[0]
        .text()
        .filter(|s| s.starts_with('[') && s.ends_with(']'))
    else {
        return false;
    };
    LatexWalker::new(text, reader::BODY.clone())
        .strict(300_000, 330)
        .get_latex_maybe_optional_arg(0, &ParsingState::default())
        .is_ok_and(|g| g.is_some_and(|(_, _, n)| n == text.len()))
}
/// 公式的位置仅用于匹配同文件定义，交付的协议中不保存原始公式或位置。
fn append_math(out: &mut Vec<Value>, content: &str, pos: usize) {
    let len = out.len();
    append_equation_span(out, content);
    if let Some(last) = out.get_mut(len) {
        last["_tex_pos"] = pos.into()
    }
}
/// 在内联链接、列表和表格中按原始顺序定位数学节点。
pub(super) fn formulas(nodes: &mut [Value], f: &mut impl FnMut(&mut Value)) {
    for node in nodes {
        if let Value::Array(items) = node {
            formulas(items, f)
        } else if matches!(
            node.get("type").and_then(Value::as_str),
            Some("equation" | "equation_inline")
        ) {
            f(node)
        } else if let Some(items) = node.get_mut("content").and_then(Value::as_array_mut) {
            formulas(items, f)
        }
    }
}
/// 模型裁剪只处理协议字段，操作后按顺序恢复后续归一化所需的位置。
fn trimmed(mut spans: Vec<Value>) -> Result<Vec<Value>> {
    let mut positions = vec![];
    formulas(&mut spans, &mut |n| {
        positions.push(
            n.as_object_mut()
                .unwrap()
                .remove("_tex_pos")
                .unwrap_or_default(),
        )
    });
    let mut spans = strip_span_dicts(&spans)?;
    let mut it = positions.into_iter();
    formulas(&mut spans, &mut |n| {
        n["_tex_pos"] = it.next().unwrap_or_default()
    });
    Ok(spans)
}
impl Converter {
    /// 参数内部默认清除边界空白，保留相邻样式与引用。
    pub(super) fn spans(&mut self, nodes: &[Node]) -> Result<Vec<Value>> {
        self.parts(
            &nodes.iter().map(Part::Parsed).collect::<Vec<_>>(),
            &[],
            true,
        )
    }
    /// 命令式样式只影响当前分组后面的内容，分组内嵌套不会污染父级。
    pub(super) fn parts(
        &mut self,
        parts: &[Part<'_>],
        styles: &[InlineStyle],
        trim: bool,
    ) -> Result<Vec<Value>> {
        static SPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s\x1c-\x1f]+").unwrap());
        let mut out = vec![];
        let mut styles = styles.to_vec();
        let mut i = 0;
        while i < parts.len() {
            let part = parts[i];
            i += 1;
            if let Some(text) = part.text() {
                append_text_span(&mut out, &SPACE.replace_all(text, " "), &styles);
                continue;
            }
            let Part::Parsed(node) = part else { continue };
            match &node.kind {
                NodeKind::Comment { .. } => continue,
                NodeKind::Specials { .. } => append_text_span(
                    &mut out,
                    &self.symbols.node_to_text(Some(node)).unwrap_or_default(),
                    &styles,
                ),
                NodeKind::Math { .. } => append_math(&mut out, formula(node), node.pos),
                NodeKind::Group { nodelist, .. } => out.extend(self.styled(nodelist, &styles)?),
                NodeKind::Macro { macroname, .. }
                    if matches!(macroname.as_str(), "bf" | "bfseries") =>
                {
                    styles.push(Bold)
                }
                NodeKind::Macro { macroname, .. }
                    if matches!(macroname.as_str(), "em" | "it" | "itshape") =>
                {
                    styles.push(Italic)
                }
                _ => {
                    if node.macroname() == Some("lstinline")
                        && let Some(group) = parts.get(i).and_then(|p| p.group())
                    {
                        append_code_span(&mut out, &source(group.nodelist().unwrap_or_default()));
                        i += 1;
                        continue;
                    }
                    if let Some(name) = node.macroname()
                        && node.nodeargd().is_some()
                        && self.command(name, node, &mut out, &styles)?
                    {
                        continue;
                    }
                    let mut end = i + usize::from(node.is_macro() && optional_group(&parts[i..]));
                    while end < parts.len() && parts[end].group().is_some() {
                        end += 1
                    }
                    let code = parts[i - 1..end]
                        .iter()
                        .map(|p| p.raw())
                        .collect::<String>();
                    append_code_span(&mut out, code.trim_end());
                    if end == i
                        && matches!(&node.kind,NodeKind::Macro{macro_post_space,..}if !macro_post_space.is_empty())
                    {
                        append_text_span(&mut out, " ", &styles)
                    }
                    i = end;
                    self.warnings.preserved();
                }
            }
        }
        if trim { trimmed(out) } else { Ok(out) }
    }
    /// 分组内部保留与前后文字相连的空白。
    fn styled(&mut self, nodes: &[Node], styles: &[InlineStyle]) -> Result<Vec<Value>> {
        self.parts(
            &nodes.iter().map(Part::Parsed).collect::<Vec<_>>(),
            styles,
            false,
        )
    }
    /// 处理已有语义规格的控制序列，未命中交给上层原地保留。
    fn command(
        &mut self,
        name: &str,
        n: &Node,
        out: &mut Vec<Value>,
        styles: &[InlineStyle],
    ) -> Result<bool> {
        let last = argument(n, -1);
        match name {
            "textbf" | "textit" | "emph" | "underline" | "textsuperscript" | "textsubscript"
            | "text" | "textrm" | "textsf" | "textsc" | "mbox" | "textcolor" | "texorpdfstring"
            | "shortstack" | "keywords" => {
                let mut nested = styles.to_vec();
                match name {
                    "textbf" => nested.push(Bold),
                    "textit" | "emph" => nested.push(Italic),
                    "underline" => nested.push(Underline),
                    "textsuperscript" | "textsubscript" => {
                        nested.retain(|s| !matches!(s, Subscript | Superscript));
                        nested.push(if name == "textsubscript" {
                            Subscript
                        } else {
                            Superscript
                        })
                    }
                    _ => {}
                }
                out.extend(self.styled(
                    if name == "texorpdfstring" {
                        argument(n, 0)
                    } else {
                        last
                    },
                    &nested,
                )?)
            }
            "url" | "href" => {
                let href = name == "href";
                let address = source(if href { argument(n, -2) } else { last })
                    .replace(r"\&", "&")
                    .replace(r"\_", "_");
                let label = if href {
                    self.styled(last, styles).and_then(trimmed)?
                } else {
                    text_spans(&address, &[])
                };
                let target = if label.iter().any(|v| v["type"] == "hyperlink") {
                    None
                } else {
                    sanitize_hyperlink_target(
                        &address,
                        LinkPolicy {
                            allow_fragment: true,
                            ..Default::default()
                        },
                    )
                };
                append_hyperlink_span(out, label, target);
            }
            "verb" => append_code_span(
                out,
                n.nodeargd()
                    .and_then(|a| a.verbatim_text.as_deref())
                    .unwrap_or(""),
            ),
            "texttt" => append_code_span(out, &inline_span_plain_text(&self.spans(last)?)),
            "ensuremath" => append_math(out, &source(last), n.pos),
            "footnote" => {
                let note = self.spans(last)?;
                if !note.is_empty() {
                    self.notes
                        .push(json!({"type":"page_footnote","content":note}))
                }
            }
            "input" | "include" | "includegraphics" | "includepdf" | "bibliography" => {
                append_code_span(out, n.latex_verbatim());
                self.warnings.warn(
                    "tex_external_reference",
                    "External TeX references were preserved without loading any files.",
                )
            }
            "\\" | "newline" | "linebreak" => append_text_span(out, "\n", styles),
            "LaTeX" | "TeX" | "XeLaTeX" => append_text_span(out, name, styles),
            "," | "quad" | "qquad" | ":" | ";" | "hspace" | "hfill" => {
                append_text_span(out, " ", styles)
            }
            "centering" | "noindent" | "vspace" | "small" | "footnotesize" | "index" | "label"
            | "color" | "boldmath" | "@" | "!" => {}
            _ if name.trim().is_empty() => append_text_span(out, " ", styles),
            _ if matches!(name, "aa" | "AA" | "ss" | "ldots" | "dots")
                || name.chars().count() == 1 =>
            {
                let value = self.symbols.node_to_text(Some(n)).unwrap_or_default();
                if value.is_empty() {
                    return Ok(false);
                }
                append_text_span(out, &value, styles)
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
/// 作者由 and 分隔，保留姓名首行，脚注和致谢不污染属性。
pub(super) fn metadata(nodes: &[Node]) -> Result<(DocumentProperties, Vec<Value>)> {
    let mut converter = Converter::default();
    let mut props = DocumentProperties {
        page_count: Some(1),
        page_count_kind: Some(PageCountKind::Logical),
        ..Default::default()
    };
    let mut title = vec![];
    for n in nodes {
        let args = argument(n, -1);
        match n.macroname() {
            Some("title") => {
                let parts = args
                    .iter()
                    .filter(|n| n.macroname() != Some("thanks"))
                    .map(Part::Parsed)
                    .collect::<Vec<_>>();
                title = converter.parts(&parts, &[], true)?;
            }
            Some("keywords") => props
                .keywords
                .push(inline_span_plain_text(&converter.spans(args)?)),
            Some("author") => {
                for author in args.split(|n| matches!(n.macroname(), Some("and" | "And" | "AND"))) {
                    let parts = author
                        .iter()
                        .filter(|n| !matches!(n.macroname(), Some("thanks" | "footnotemark")))
                        .map(Part::Parsed)
                        .collect::<Vec<_>>();
                    let name = inline_span_plain_text(&converter.parts(&parts, &[], true)?);
                    if let Some(value) = name
                        .split('\n')
                        .next()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        props.authors.push(value.to_owned())
                    }
                }
            }
            _ => {}
        }
    }
    let name = inline_span_plain_text(&title)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    props.title = (!name.is_empty()).then_some(name);
    Ok((props, title))
}
