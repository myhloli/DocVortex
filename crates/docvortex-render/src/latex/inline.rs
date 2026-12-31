//! TeX 文本和 URL 使用不同的转义语义。行内公式按已保存的数学表达式写出。
use crate::planner::anchor_blocks;
use docvortex_common::unicode::is_space;
use docvortex_schema::{Block, InlineSpan, InlineStyle, MiddleJson};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
};

pub(super) struct Anchors {
    targets: HashMap<String, String>,
    emitted: HashSet<String>,
}
impl Anchors {
    /// 预先收集有效目标，允许从目录前向引用后面的章节。
    pub(super) fn new(middle: &MiddleJson) -> Self {
        let targets = anchor_blocks(middle)
            .filter_map(|b| b.anchor.as_deref())
            .map(|a| {
                let key = a.trim_matches(is_space);
                (
                    key.to_owned(),
                    format!(
                        "docvortex-{}",
                        hex::encode(&Sha256::digest(key.as_bytes())[..12])
                    ),
                )
            })
            .collect();
        Self {
            targets,
            emitted: HashSet::new(),
        }
    }
    /// 引用无法解析时保留标签，不生成悬空链接。
    pub(super) fn link(&self, anchor: Option<&str>, label: String) -> String {
        match anchor.and_then(|s| self.targets.get(s.trim_matches(is_space))) {
            Some(target) => format!(r"\hyperlink{{{target}}}{{{label}}}"),
            None => label,
        }
    }
    /// 每个目标仅在首个可见块发出一次。
    pub(super) fn emit(&mut self, block: &Block) -> String {
        if let Some(target) = block
            .anchor
            .as_ref()
            .and_then(|key| self.targets.get(key.trim_matches(is_space)))
            && self.emitted.insert(target.clone())
        {
            format!(r"\hypertarget{{{target}}}{{}}")
        } else {
            String::new()
        }
    }
    /// 分别处理样式叠加、公式、等宽代码和禁止嵌套的链接。
    pub(super) fn spans(&self, spans: &[InlineSpan]) -> String {
        use InlineStyle::*;
        let mut out = String::new();
        for span in spans {
            match span {
                InlineSpan::Text { content, styles } => {
                    for style in styles {
                        out.push_str(match style {
                            Bold => r"\textbf{",
                            Italic => r"\textit{",
                            Underline => r"\uline{",
                            Emphasis => r"\CJKunderdot[format=\normalcolor]{",
                            Strikethrough => r"\sout{",
                            Superscript => r"\textsuperscript{",
                            Subscript => r"\textsubscript{",
                        })
                    }
                    out.push_str(&escape(content, true));
                    out.extend(std::iter::repeat_n('}', styles.len()))
                }
                InlineSpan::EquationInline { content } => write!(out, r"\({content}\)").unwrap(),
                InlineSpan::CodeInline { content } => {
                    let code = escape(&content.replace('\t', "    "), true).replace(' ', r"\ ");
                    write!(out, r"\texttt{{{code}}}").unwrap()
                }
                InlineSpan::Hyperlink { url, content } => {
                    let label = self.spans(content);
                    if let Some(key) = url.strip_prefix('#') {
                        out.push_str(&self.link(Some(key), label))
                    } else {
                        write!(out, r"\href{{{}}}{{{label}}}", escape_url(url)).unwrap()
                    }
                }
            }
        }
        out
    }
}
/// 统一换行以便代码块保留原行数。
pub(super) fn normalize_lines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}
/// 普通文本保留换行，标题等单行位置改为空格。
pub(super) fn escape(content: &str, multiline: bool) -> String {
    escape_string(&normalize_lines(content), false, multiline)
}
/// URL 不接受换行，斜杠和波浪号按 hyperref 规则编码。
pub(super) fn escape_url(content: &str) -> String {
    escape_string(content, true, false)
}
/// 只转换原输入字符，不对新写入的转义序列做第二次替换。
fn escape_string(input: &str, url: bool, multiline: bool) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '\n' if !url => out.push_str(if multiline {
                r"\DocVortexLineBreak{}"
            } else {
                " "
            }),
            _ if c.is_ascii_control() && c != '\t' => {
                if !url {
                    out.push('\u{fffd}')
                }
            }
            '\\' => out.push_str(if url { "/" } else { r"\textbackslash{}" }),
            '{' | '}' | '$' | '&' | '#' | '_' | '%' => {
                out.push('\\');
                out.push(c)
            }
            '~' => out.push_str(if url {
                r"\string~"
            } else {
                r"\textasciitilde{}"
            }),
            '^' => out.push_str(if url {
                r"\string^"
            } else {
                r"\textasciicircum{}"
            }),
            _ => out.push(c),
        }
    }
    out
}
