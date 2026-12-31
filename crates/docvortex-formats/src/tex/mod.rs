//! 单文件 TeX 语义转换，不执行文档、宏包或外部工具。
use super::{RawPages, limit};
use docvortex_common::content::spans::*;
use docvortex_schema::{
    Diagnostic, DocumentError, DocumentProperties, InlineStyle, PageCountKind, Result,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tex2word_latexwalker::{
    ContextDb, LatexWalker, MacroSpec, Node, NodeKind, ParsingState, Stop, WalkError,
    latex2text::LatexNodes2Text,
};
mod flow;
mod inline;
mod math;
mod reader;
mod table;

#[derive(Default)]
struct Warnings(Vec<Diagnostic>);
impl Warnings {
    /// 对同一诊断只保留最早出现的位置，全文件只有一个逻辑页。
    fn warn(&mut self, code: &str, text: &str) {
        if !self.0.iter().any(|d| d.code == code) {
            self.0.push(Diagnostic::new(code, text, Some(0)))
        }
    }
    /// 不能明确解释的构造应原地保留。
    fn preserved(&mut self) {
        self.warn(
            "tex_source_preserved",
            "Unresolved TeX constructs were retained as source.",
        )
    }
}
#[derive(Default)]
struct Converter {
    warnings: Warnings,
    notes: Vec<Value>,
    symbols: LatexNodes2Text,
    table_slots: usize,
    chapter: bool,
}
/// 返回参数原始节点，保留缺失可选参数的位置。
fn arguments(node: &Node) -> &[Option<Node>] {
    node.nodeargd().map_or(&[], |a| a.argnlist.as_slice())
}
/// 解开一层参数分组，单字符和裸命令也保留为独立节点。
fn argument(node: &Node, index: isize) -> &[Node] {
    let args = arguments(node);
    let offset = if index < 0 {
        args.len().wrapping_add_signed(index)
    } else {
        index as usize
    };
    match args.get(offset).and_then(Option::as_ref) {
        Some(n) if n.is_group() => n.nodelist().unwrap_or(&[]),
        Some(n) => std::slice::from_ref(n),
        None => &[],
    }
}
/// 按词元实际占用的原始区间拼接，不重写转义和空白。
fn source(nodes: &[Node]) -> String {
    nodes.iter().map(Node::latex_verbatim).collect()
}
/// 从解析库提供的边界取出数学正文。
fn formula(node: &Node) -> &str {
    let NodeKind::Math {
        delimiters: (left, right),
        ..
    } = &node.kind
    else {
        return "";
    };
    node.latex_verbatim()
        .strip_prefix(left)
        .and_then(|s| s.strip_suffix(right))
        .unwrap_or_default()
        .trim()
}
/// 提取 TeX 文档属性，不扫描正文、不展开自定义公式。
pub fn read_tex_properties(data: &[u8]) -> Result<(DocumentProperties, Vec<String>)> {
    reader::read(data, |w| match reader::checked(reader::header(w))? {
        Some(header) => Ok((inline::metadata(&header.declarations)?.0, vec![])),
        None => Ok((
            inline::metadata(&[])?.0,
            vec!["Cannot read TeX declarations".into()],
        )),
    })
}
/// 整体语法破损时保留经换行规范化的源码，不猜测残缺的环境边界。
pub fn convert_tex(data: &[u8]) -> Result<(RawPages, DocumentProperties, Vec<Diagnostic>)> {
    reader::read(data, |w| {
        let header = reader::checked(reader::header(w))?;
        let (properties, title) =
            inline::metadata(header.as_ref().map_or(&[], |h| h.declarations.as_slice()))?;
        if let Some(h) = header
            && let Some(nodes) = reader::checked(reader::body(w, h.start))?
        {
            let mut converter = Converter {
                chapter: nodes.iter().any(|n| n.macroname() == Some("chapter")),
                ..Default::default()
            };
            let mut blocks = vec![];
            if !title.is_empty() {
                blocks.push(json!({"type":"doc_title","level":1,"content":title}))
            }
            converter.flow(&nodes, &mut blocks, false)?;
            blocks.append(&mut converter.notes);
            math::finish(&mut blocks, h.preamble, nodes, &mut converter.warnings);
            let page = blocks
                .into_iter()
                .map(|b| match b {
                    Value::Object(raw) => Ok(raw),
                    _ => Err(docvortex_schema::invalid("Invalid TeX block")),
                })
                .collect::<Result<_>>()?;
            return Ok((vec![page], properties, converter.warnings.0));
        }
        let warning = Diagnostic::new(
            "tex_parse_failed",
            "Cannot parse TeX structure; the original source was retained.",
            Some(0),
        );
        let block = serde_json::from_value(
            json!({"type":"code","content":w.source(),"guess_lang":"latex"}),
        )?;
        Ok((vec![vec![block]], properties, vec![warning]))
    })
}

#[cfg(test)]
mod tests;
