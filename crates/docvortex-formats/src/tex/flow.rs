//! 按文档源顺序将环境、段落和嵌套列表投影为原始块。
use super::*;
use inline::Part;
use regex::Regex;
use std::sync::LazyLock;
const HEADINGS: [&str; 6] = [
    "chapter",
    "section",
    "subsection",
    "subsubsection",
    "paragraph",
    "subparagraph",
];
/// 标准列表环境允许递归嵌套。
fn list_kind(name: &str) -> bool {
    matches!(name, "itemize" | "enumerate" | "description")
}
impl Converter {
    /// 提交当前文本并保留附加的列表标签。
    fn emit(
        &mut self,
        pending: &mut Vec<Part<'_>>,
        out: &mut Vec<Value>,
        label: &str,
    ) -> Result<()> {
        let spans = self.parts(pending, &[], true)?;
        if !spans.is_empty() {
            let mut item = json!({"type":"text","content":spans});
            if !label.is_empty() {
                item["list_label"] = label.into()
            }
            out.push(item)
        }
        pending.clear();
        Ok(())
    }
    /// 嵌套列表紧跟所属条目，实际编号留给公共后处理逻辑。
    fn list(&mut self, node: &Node) -> Result<Value> {
        let mut children = vec![];
        let mut pending = vec![];
        let mut nested = vec![];
        let mut label = String::new();
        for n in node.nodelist().unwrap_or_default() {
            if n.macroname() == Some("item") {
                self.emit(&mut pending, &mut children, &label)?;
                children.append(&mut nested);
                label = inline_span_plain_text(&self.spans(argument(n, -1))?);
            } else if n.environmentname().is_some_and(list_kind) {
                nested.push(self.list(n)?);
                pending.push(Part::Text(" "));
            } else {
                pending.push(Part::Parsed(n));
            }
        }
        self.emit(&mut pending, &mut children, &label)?;
        children.append(&mut nested);
        Ok(
            json!({"type":"list","attribute":if node.environmentname()==Some("enumerate"){"ordered"}else{"unordered"},"sub_type":"text","content":children}),
        )
    }
    /// 特殊环境走独立投影，其他容器继续按正文递归。
    fn environment(&mut self, n: &Node, out: &mut Vec<Value>, in_table: bool) -> Result<()> {
        let name = n.environmentname().unwrap_or("").trim_end_matches('*');
        let nodes = n.nodelist().unwrap_or_default();
        match name {
            "equation" | "align" | "alignat" | "gather" | "multline" | "flalign" | "eqnarray"
            | "displaymath" => {
                let latex = if name == "displaymath" {
                    source(nodes)
                } else {
                    n.latex_verbatim().into()
                };
                out.push(json!({"type":"equation","content":latex.trim(),"_tex_pos":n.pos}))
            }
            _ if list_kind(name) => out.push(self.list(n)?),
            "verbatim" | "lstlisting" | "minted" | "Verbatim" => {
                let content = n
                    .nodeargd()
                    .and_then(|a| a.verbatim_text.as_ref())
                    .cloned()
                    .unwrap_or_else(|| source(nodes));
                out.push(json!({"type":"code","content":content}))
            }
            "tabular" | "tabularx" => {
                let before = self.notes.len();
                if let Some(parts) = self.table(nodes)? {
                    out.push(json!({"type":"table","content":parts}))
                } else {
                    self.notes.truncate(before);
                    self.warnings.warn(
                        "tex_table_preserved",
                        "An ambiguous TeX table was retained as source.",
                    );
                    out.push(
                        json!({"type":"code","content":n.latex_verbatim(),"guess_lang":"latex"}),
                    )
                }
            }
            "comment" => {}
            "tikzpicture" | "algorithm" | "algorithmic" | "longtable" | "picture" => {
                self.warnings.preserved();
                out.push(json!({"type":"code","content":n.latex_verbatim(),"guess_lang":"latex"}))
            }
            _ => self.flow(nodes, out, in_table || name == "table")?,
        }
        Ok(())
    }
    /// 空行结束普通段，标题与题注明确分级，标签只绑定到直接相邻的可命名块。
    pub(super) fn flow(
        &mut self,
        nodes: &[Node],
        out: &mut Vec<Value>,
        in_table: bool,
    ) -> Result<()> {
        static BLANK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n(?:[ \t]*\n)+").unwrap());
        let mut pending = vec![];
        for n in nodes {
            match &n.kind {
                NodeKind::Comment { .. } => continue,
                NodeKind::Chars { chars } => {
                    for (i, part) in BLANK.split(chars).enumerate() {
                        if i > 0 {
                            self.emit(&mut pending, out, "")?
                        }
                        pending.push(Part::Text(part))
                    }
                    continue;
                }
                NodeKind::Math { displaytype, .. } if displaytype == "display" => {
                    self.emit(&mut pending, out, "")?;
                    out.push(json!({"type":"equation","content":formula(n),"_tex_pos":n.pos}));
                    continue;
                }
                NodeKind::Environment { .. } => {
                    self.emit(&mut pending, out, "")?;
                    self.environment(n, out, in_table)?;
                    continue;
                }
                NodeKind::Group { nodelist, .. } if nodelist.iter().any(Node::is_environment) => {
                    self.emit(&mut pending, out, "")?;
                    self.flow(nodelist, out, in_table)?;
                    continue;
                }
                _ => {}
            }
            let name = n.macroname().unwrap_or("");
            match name {
                "title"
                | "author"
                | "date"
                | "maketitle"
                | "bibliographystyle"
                | "tableofcontents"
                | "newcommand"
                | "renewcommand"
                | "providecommand"
                | "DeclareMathOperator"
                | "DeclarePairedDelimiter"
                | "usepackage"
                | "setlength"
                | "setcounter" => {}
                "par" | "newpage" | "clearpage" | "bibitem" => {
                    self.emit(&mut pending, out, "")?;
                    if name == "bibitem" {
                        pending.push(Part::Parsed(n))
                    }
                }
                "caption" => {
                    self.emit(&mut pending, out, "")?;
                    let spans = self.spans(argument(n, -1))?;
                    if !spans.is_empty() {
                        out.push(json!({"type":if in_table{"table_caption"}else{"text"},"content":spans}))
                    }
                }
                "label" => {
                    if let Some(last) = out.last_mut()
                        && matches!(
                            last["type"].as_str(),
                            Some("paragraph_title" | "table_caption")
                        )
                        && last.get("anchor").is_none()
                        && pending
                            .iter()
                            .all(|p| matches!(p,Part::Text(s) if s.trim().is_empty()))
                    {
                        last["anchor"] = source(argument(n, -1)).trim().into()
                    }
                }
                _ if HEADINGS.contains(&name) => {
                    self.emit(&mut pending, out, "")?;
                    let spans = self.spans(argument(n, -1))?;
                    if !spans.is_empty() {
                        let index = HEADINGS.iter().position(|s| *s == name).unwrap();
                        let level = (index + 1 + usize::from(self.chapter)).clamp(2, 6);
                        out.push(json!({"type":"paragraph_title","content":spans,"level":level}))
                    }
                }
                _ => pending.push(Part::Parsed(n)),
            }
        }
        self.emit(&mut pending, out, "")
    }
}
