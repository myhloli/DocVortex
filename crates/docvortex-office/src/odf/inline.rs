//! 有序行内节点和块级浮动内容。保留注释相对于换页与列表分段的位置。
use super::*;
use docvortex_common::{assets::unescape_html, content::mathml::mathml_to_latex};
pub enum Atom {
    Text(String, Style, Option<String>),
    Break,
    Math(String),
    Image(String, String),
    Blocks(Vec<Value>, bool),
    Note(String),
}
pub enum Flow {
    Block(Value),
    Note(String),
    Master(String),
}
/// 书签先找点标记，找不到再找范围起点。
pub fn anchor(n: Node<'_, '_>) -> Option<String> {
    ["bookmark", "bookmark-start"].into_iter().find_map(|tag| {
        let s = n.find(TEXT, tag)?.attr(TEXT, "name");
        (!s.is_empty()).then(|| s.to_owned())
    })
}
/// 展平脚注、批注和页眉时保留可见正文，去除表格中的结构标签。
pub fn flatten(blocks: &[Value]) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new("<[^>]+>").unwrap());
    let mut out = vec![];
    for v in blocks {
        match &v["content"] {
            Value::String(s) if !s.trim().is_empty() => {
                out.push(unescape_html(&TAG.replace_all(s, "")).trim().to_owned())
            }
            Value::Array(xs) if !xs.is_empty() => {
                let s = if xs.iter().all(|v| {
                    matches!(
                        v["type"].as_str(),
                        Some("text" | "equation_inline" | "code_inline" | "hyperlink")
                    )
                }) {
                    inline_span_plain_text(xs)
                } else {
                    flatten(xs)
                };
                if !s.is_empty() {
                    out.push(s)
                }
            }
            _ => (),
        }
    }
    out.join("\n")
}
/// 显式空格数可有任意前导零，过大值先截到单节点上限。
fn count(s: &str) -> usize {
    let s = s.trim();
    let s = s.strip_prefix('+').unwrap_or(s);
    if s.is_empty() || !s.bytes().all(|v| v.is_ascii_digit()) {
        return 1;
    }
    let n = s.trim_start_matches('0');
    if n.is_empty() {
        1
    } else {
        n.parse::<usize>().unwrap_or(10000).clamp(1, 10000)
    }
}
/// 压缩 XML 的常规空白，显式空格与制表由各自节点单独处理。
fn text(out: &mut Vec<Atom>, s: &str, style: Style, link: Option<&str>) {
    static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new("[\t\r\n ]+").unwrap());
    if !s.is_empty() {
        out.push(Atom::Text(
            WS.replace_all(s, " ").into_owned(),
            style,
            link.map(str::to_owned),
        ))
    }
}
/// 图片的替代文字留在原段，图片数据由独立块持有。
pub fn image_block(uri: &str, alt: &str) -> Value {
    let mut image = json!({"type":"image","image_base64":uri});
    if !alt.is_empty() {
        image["content"] = alt.into()
    }
    image
}
impl Atom {
    /// 表内按 ODF 顺序包裹样式，双引号和单引号也参与转义。
    pub fn html(&self, out: &mut String, omit_image: bool) {
        match self {
            Self::Text(s, style, url) => {
                let mut html = escape_html(s, true);
                for (st, tag) in style.0.iter().zip(["strong", "em", "u", "s", "sup", "sub"]) {
                    if *st == Some(true) {
                        html = format!("<{tag}>{html}</{tag}>")
                    }
                }
                if let Some(url) = url {
                    html = format!(r#"<a href="{}">{html}</a>"#, escape_html(url, true))
                }
                out.push_str(&html)
            }
            Self::Break => out.push_str("<br/>"),
            Self::Math(s) => out.push_str(&format!("<eq>{}</eq>", escape_html(s, true))),
            Self::Image(uri, alt) if !omit_image => out.push_str(&format!(
                r#"<img src="{}" alt="{}"/>"#,
                escape_html(uri, true),
                escape_html(alt, true)
            )),
            _ => (),
        }
    }
}
/// 先将连续同样式的文本片段合并，再将连续同目标超链接组装为单个行内跨度。
pub fn model(atoms: &[Atom]) -> Result<Vec<Value>> {
    let mut out = vec![];
    let mut parts = Vec::<Segment>::new();
    for a in atoms {
        match a {
            Atom::Text(s, style, link) => {
                let styles = style.names();
                if let Some(last) = parts.last_mut()
                    && last.styles == styles
                    && last.link == *link
                {
                    last.text.push_str(s)
                } else {
                    parts.push(Segment::new(s, styles, link.as_deref()))
                }
                continue;
            }
            Atom::Blocks(..) | Atom::Note(_) => continue,
            _ => (),
        }
        let trim = out.is_empty();
        extend_inline_spans(&mut out, rich::spans(std::mem::take(&mut parts), trim));
        match a {
            Atom::Math(tex) => append_equation_span(&mut out, tex),
            Atom::Image(_, alt) => append_text_span(&mut out, alt, &[]),
            Atom::Break => append_text_span(&mut out, "\n", &[]),
            _ => (),
        }
    }
    let trim = out.is_empty();
    extend_inline_spans(&mut out, rich::spans(parts, trim));
    strip_span_dicts(&out)
}
impl Parser<'_, '_, '_, '_> {
    /// 以段落样式为入口，逐个内联节点传递实际样式和安全链接。
    pub fn atoms(&mut self, n: Node<'_, '_>) -> Result<Vec<Atom>> {
        let style = self
            .styles
            .text("paragraph", n.attr(TEXT, "style-name"), Style::default());
        let mut out = vec![];
        self.walk(n, style, None, &mut out)?;
        Ok(out)
    }
    /// roxmltree 的尾随文字是独立文本子节点，递归返回后自然使用父级样式。
    fn walk(
        &mut self,
        n: Node<'_, '_>,
        style: Style,
        link: Option<&str>,
        out: &mut Vec<Atom>,
    ) -> Result<()> {
        for child in n.children() {
            if child.is_text() {
                text(out, child.text().unwrap_or_default(), style, link);
                continue;
            }
            if !child.is_element() {
                continue;
            }
            match child.tag() {
                (TEXT, "span") => self.walk(
                    child,
                    self.styles
                        .text("text", child.attr(TEXT, "style-name"), style),
                    link,
                    out,
                )?,
                (TEXT, "a") => {
                    let url = rich::document_target(child.attr(XLINK, "href"))
                        .filter(|s| s.strip_prefix('#').is_none_or(|a| self.anchors.contains(a)));
                    self.walk(child, style, url.or(link), out)?
                }
                (TEXT, "s") => {
                    let num = count(child.attr(TEXT, "c"));
                    let max = limit("odf.text.MAX_EXPANSION_TEXT_BYTES", 64 << 20);
                    if num > max.saturating_sub(self.budget.text) {
                        return Err(over(format!("max_expansion_text_bytes={max}")));
                    }
                    self.budget.text += num;
                    out.push(Atom::Text(" ".repeat(num), style, link.map(str::to_owned)))
                }
                (TEXT, "tab") => text(out, " ", style, link),
                (TEXT, "line-break") => out.push(Atom::Break),
                (TEXT, "soft-page-break" | "bookmark" | "bookmark-start" | "bookmark-end")
                | (OFFICE, "annotation-end") => (),
                (TEXT, "note") => {
                    let citation = child
                        .child(TEXT, "note-citation")
                        .map(|v| v.value().trim().to_owned())
                        .unwrap_or_else(|| {
                            (self.notes.len()
                                + out.iter().filter(|v| matches!(v, Atom::Note(_))).count()
                                + 1)
                            .to_string()
                        });
                    text(out, &format!("[{citation}]"), style, link);
                    if let Some(body) = child.child(TEXT, "note-body") {
                        let visible = flatten(&self.container(body)?);
                        if !visible.is_empty() {
                            out.push(Atom::Note(format!("[{citation}] {visible}")))
                        }
                    }
                }
                (OFFICE, "annotation") => {
                    let s = flatten(&self.container(child)?);
                    if !s.trim().is_empty() {
                        out.push(Atom::Note(s.trim().into()))
                    }
                }
                (DRAW, "frame") => {
                    let (atom, blocks) = self.frame(child)?;
                    let image = matches!(atom, Some(Atom::Image(..)));
                    out.extend(atom);
                    if !blocks.is_empty() {
                        out.push(Atom::Blocks(blocks, image))
                    }
                }
                (MATH, "math") => out.extend(
                    mathml_to_latex(child)
                        .filter(|s| !s.is_empty())
                        .map(Atom::Math),
                ),
                _ => self.walk(child, style, link, out)?,
            }
        }
        Ok(())
    }
    /// 纯公式段落独立成块，其余先输出段落内容，然后按源顺序展开浮动块与注释。
    pub fn paragraph(&mut self, n: Node<'_, '_>) -> Result<Vec<Flow>> {
        let atoms = self.atoms(n)?;
        let content = model(&atoms)?;
        let mut out = vec![];
        if !content.is_empty() {
            let mut it = atoms
                .iter()
                .filter(|a| !matches!(a, Atom::Blocks(..) | Atom::Note(_)));
            let mut v = if let Some(Atom::Math(tex)) = it.next()
                && it.next().is_none()
            {
                json!({"type":"equation","content":tex})
            } else if self.styles.title(n.attr(TEXT, "style-name")) {
                json!({"type":"doc_title","level":1,"content":content})
            } else if n.tag() == (TEXT, "h") {
                let level = n
                    .attr(TEXT, "outline-level")
                    .trim()
                    .parse::<i64>()
                    .unwrap_or(1)
                    .saturating_add(1)
                    .clamp(2, 6);
                json!({"type":"paragraph_title","level":level,"is_numbered_style":false,"content":content})
            } else {
                json!({"type":"text","content":content})
            };
            if matches!(v["type"].as_str(), Some("doc_title" | "paragraph_title"))
                && let Some(s) = anchor(n)
            {
                v["anchor"] = s.into()
            }
            out.push(Flow::Block(v))
        }
        for a in atoms {
            match a {
                Atom::Blocks(blocks, _) => out.extend(blocks.into_iter().map(Flow::Block)),
                Atom::Note(v) => out.push(Flow::Note(v)),
                _ => (),
            }
        }
        Ok(out)
    }
}
