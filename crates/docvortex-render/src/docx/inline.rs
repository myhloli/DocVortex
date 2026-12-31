//! Word 行内对象按书签作用域写入，保留制表、换行、显式样式及无法转换的公式。
use super::Renderer;
use crate::{
    formula,
    planner::anchor_blocks,
    xml::{escape, normalize},
};
use docvortex_common::unicode::is_space;
use docvortex_schema::{Block, InlineSpan, InlineStyle, MiddleJson, inline_text};
use regex::Regex;
use sha1_smol::Sha1;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fmt::Write,
    sync::LazyLock,
};

#[derive(Default)]
pub(super) struct Bookmarks {
    names: HashMap<String, String>,
    attached: HashSet<String>,
}
impl Bookmarks {
    /// Word 书签需以字母起始，截断或替换后重名时追加与旧版相同的摘要。
    pub fn new(doc: &MiddleJson) -> Self {
        static UNSAFE: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^A-Za-z0-9_]+").unwrap());
        let mut out = Self::default();
        let mut used = HashSet::new();
        for b in anchor_blocks(doc) {
            let key = b.anchor.as_deref().unwrap().trim_matches(is_space);
            if out.names.contains_key(key) {
                continue;
            }
            let name = UNSAFE.replace_all(key, "_");
            let mut base = name.trim_matches('_').to_owned();
            if !base.starts_with(|c: char| c.is_ascii_alphabetic()) {
                base.insert_str(0, "b_")
            }
            let prefix = |n: usize| &base[..n.min(base.len())];
            let mut name = prefix(40).to_string();
            if used.contains(&name) {
                let sha = Sha1::from(key.as_bytes()).digest().to_string();
                name = format!("{}_{}", prefix(31), &sha[..8]);
                for ordinal in 1.. {
                    if !used.contains(&name) {
                        break;
                    }
                    let suffix = format!("_{ordinal}");
                    name = format!("{}{suffix}", prefix(40 - suffix.len()))
                }
            }
            used.insert(name.clone());
            out.names.insert(key.to_owned(), name);
        }
        out
    }
    /// 指向未登记书签时保持标签内容的正常排版。
    fn lookup(&self, anchor: &str) -> Option<&str> {
        self.names
            .get(anchor.trim_matches(is_space))
            .map(String::as_str)
    }
    /// 只为第一个可见段落附加同名书签，在段落属性之后开始、正文末尾结束。
    pub fn attach(&mut self, b: &Block, text: String) -> String {
        let Some(k) = b.anchor.as_deref() else {
            return text;
        };
        let key = k.trim_matches(is_space);
        if inline_text(b.spans()).trim_matches(is_space).is_empty() {
            return text;
        }
        let id = self.attached.len();
        if let Some(name) = self.names.get(key)
            && self.attached.insert(key.into())
        {
            format!(
                r#"<w:bookmarkStart w:id="{id}" w:name="{name}"/>{text}<w:bookmarkEnd w:id="{id}"/>"#
            )
        } else {
            text
        }
    }
}

/// 保留空段落属性节点，只有明示的非默认样式才写 pStyle。
pub(super) fn paragraph(style: &str, props: &str, inner: &str) -> String {
    let fmt = if style.is_empty() && props.is_empty() {
        "<w:pPr/>".to_owned()
    } else {
        let style = if style.is_empty() {
            String::new()
        } else {
            format!(r#"<w:pStyle w:val="{style}"/>"#)
        };
        format!("<w:pPr>{style}{props}</w:pPr>")
    };
    format!("<w:p>{fmt}{inner}</w:p>")
}
/// 只有带可见标记的文字两端空格才转换为不换行空格。
fn visible_spaces<'a>(s: &'a str, styles: &[InlineStyle]) -> Cow<'a, str> {
    use InlineStyle::*;
    if !styles
        .iter()
        .any(|x| matches!(x, Underline | Strikethrough | Emphasis))
        || !(s.starts_with(' ') || s.ends_with(' '))
    {
        return Cow::Borrowed(s);
    }
    let inner = s.trim_matches(' ');
    let lead = s.len() - s.trim_start_matches(' ').len();
    let tail = s.len() - inner.len() - lead;
    Cow::Owned(format!(
        "{}{inner}{}",
        "\u{a0}".repeat(lead),
        "\u{a0}".repeat(tail)
    ))
}
/// 同一个 run 内按 Word 的 tab 与 br 边界分段，必要时设置 xml:space。
fn text(out: &mut String, s: &str) {
    let mut start = 0;
    for (end, c) in s
        .match_indices(['\r', '\n', '\t'])
        .chain(std::iter::once((s.len(), "")))
    {
        if start < end {
            let word = &s[start..end];
            let space = if word.starts_with(is_space) || word.ends_with(is_space) {
                r#" xml:space="preserve""#
            } else {
                ""
            };
            write!(out, "<w:t{space}>{}</w:t>", escape(word, false)).unwrap()
        }
        if c == "\t" {
            out.push_str("<w:tab/>")
        } else if !c.is_empty() {
            out.push_str("<w:br/>")
        }
        start = end + c.len();
    }
}
/// 生成沿用段落样式的普通文字，用于代码、自动编号、公式编号及空间表。
pub(super) fn simple(s: &str) -> String {
    if s.is_empty() {
        return "<w:r/>".into();
    }
    let mut out = String::from("<w:r>");
    text(&mut out, s);
    out.push_str("</w:r>");
    out
}
/// 按 OOXML 顺序写显式字形属性，公式降级采用等宽字体并保持原文。
fn run(out: &mut String, s: &str, styles: &[InlineStyle], link: bool, code: bool, fallback: bool) {
    use InlineStyle::*;
    out.push_str("<w:r><w:rPr>");
    if code || fallback {
        out.push_str(r#"<w:rFonts w:ascii="Courier New" w:hAnsi="Courier New"/>"#)
    }
    for (k, name) in [(Bold, "b"), (Italic, "i"), (Strikethrough, "strike")] {
        let val = if styles.contains(&k) {
            ""
        } else {
            r#" w:val="0""#
        };
        write!(out, "<w:{name}{val}/>").unwrap();
    }
    if link {
        out.push_str(r#"<w:color w:val="0563C1"/>"#)
    } else if fallback {
        out.push_str(r#"<w:color w:val="555555"/>"#)
    }
    if code || fallback {
        out.push_str(r#"<w:sz w:val="18"/>"#)
    }
    let u = if link || styles.contains(&Underline) {
        "single"
    } else {
        "none"
    };
    write!(out, r#"<w:u w:val="{u}"/>"#).unwrap();
    if styles.contains(&Superscript) {
        out.push_str(r#"<w:vertAlign w:val="superscript"/>"#)
    } else if styles.contains(&Subscript) {
        out.push_str(r#"<w:vertAlign w:val="subscript"/>"#)
    }
    if styles.contains(&Emphasis) {
        out.push_str(r#"<w:em w:val="underDot"/>"#)
    }
    out.push_str("</w:rPr>");
    text(out, &visible_spaces(s, styles));
    out.push_str("</w:r>")
}

impl Renderer<'_> {
    /// 包装目录和正文的内部跳转。失配时还原正常文本样式。
    pub(super) fn internal(&mut self, anchor: &str, spans: &[InlineSpan]) -> String {
        let Some(name) = self.bookmarks.lookup(anchor) else {
            return self.inline(spans, false);
        };
        let mut s = format!(r#"<w:hyperlink w:anchor="{name}" w:history="1">"#);
        s.push_str(&self.inline(spans, true));
        s.push_str("</w:hyperlink>");
        s
    }
    /// 处理正文、超链接、等宽文字、原生公式和独立裸上下标。
    pub(super) fn inline(&mut self, spans: &[InlineSpan], link: bool) -> String {
        static SCRIPT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^\s*([\^_])\s*\{([^{}\\]+)\}\s*$").unwrap());
        let mut out = String::new();
        for span in spans {
            match span {
                InlineSpan::Text { content, styles } => {
                    run(&mut out, content, styles, link, false, false)
                }
                InlineSpan::CodeInline { content } => {
                    run(&mut out, content, &[], link, true, false)
                }
                InlineSpan::EquationInline { content } => {
                    if let Some(c) = SCRIPT.captures(content) {
                        let v = if &c[1] == "^" {
                            InlineStyle::Superscript
                        } else {
                            InlineStyle::Subscript
                        };
                        run(&mut out, &c[2], &[v], link, false, false)
                    } else if link {
                        run(&mut out, content, &[], true, false, false)
                    } else if let Ok(xml) = formula::omml(content, false) {
                        out.push_str(&xml)
                    } else {
                        run(&mut out, content, &[], false, false, true)
                    }
                }
                InlineSpan::Hyperlink { url, content } => {
                    if link || url.is_empty() || url == "." {
                        out.push_str(&self.inline(content, link))
                    } else if let Some(key) = url.strip_prefix('#') {
                        out.push_str(&self.internal(key, content))
                    } else {
                        let id = self.package.relation(&normalize(url), true);
                        write!(
                            out,
                            r#"<w:hyperlink r:id="rId{id}">{}</w:hyperlink>"#,
                            self.inline(content, true)
                        )
                        .unwrap()
                    }
                }
            }
        }
        out
    }
}
