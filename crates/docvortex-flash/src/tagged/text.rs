//! 从标记内容和结构属性恢复行内语义。ActualText 的替换作用域是同一标记在本次 Form 中的出现。
use super::*;
use docvortex_common::content::{mathml::mathml_to_latex, tex::strip_formula_delimiters};
use docvortex_core::text_pipeline::clean_pdf_text;

/// 结构化 PDF 仅采用字体描述符的显式字重和样式标志。
fn font(c: &Char) -> Vec<InlineStyle> {
    let mut styles = vec![];
    if c.font.weight >= 600 || c.font.flags & (1 << 18) != 0 {
        styles.push(InlineStyle::Bold)
    }
    if c.font.flags & 64 != 0 {
        styles.push(InlineStyle::Italic)
    }
    styles
}
/// 邻接字形须同时满足垂直中心或基线一致以及横向间隔限制。
pub(super) fn neighbors(l: &Char, r: &Char) -> bool {
    let (a, b) = (ink(l), ink(r));
    let h = (a[3] - a[1]).max(b[3] - b[1]);
    let gap = b[0] - a[2];
    let dy = match (l.origin, r.origin) {
        (Some(x), Some(y)) => (x[1] - y[1]).abs(),
        _ => (a[1] + a[3] - (b[1] + b[3])).abs() / 2.,
    };
    gap >= -0.15 * h && gap <= 1.5 * h && dy <= 0.4 * h
}
/// 只吸附同一流和 Form 实例内未标注且独立绘制的短句末标点。
pub(super) fn trailing(previous: &Object, current: &Object) -> bool {
    if current.artifact
        || !current.marks.is_empty()
        || previous.artifact
        || previous.stream != current.stream
        || previous.occurrence != current.occurrence
    {
        return false;
    }
    let Some(b) = current.bbox else { return false };
    let mut inked = current.chars.iter().filter(|c| visible(c));
    let (Some(l), Some(r)) = (
        previous.chars.iter().rev().find(|c| visible(c)),
        inked.next(),
    ) else {
        return false;
    };
    if inked.next().is_some()
        || !matches!(r.text.as_str(), "." | "," | ";" | ":")
        || l.rotation != 0.
        || r.rotation != 0.
    {
        return false;
    }
    let (Some(x), Some(y)) = (l.origin, r.origin) else {
        return false;
    };
    let a = ink(l);
    let em = (a[3] - a[1]).max(l.font.size);
    b[3] > b[1]
        && b[3] - b[1] <= 1.25 * em
        && b[0] - a[2] >= -0.1 * em
        && b[0] - a[2] <= 0.4 * em
        && (x[1] - y[1]).abs() <= 0.15 * em
}
/// 按可见字符坐标截取富文本，错误归入本节点的结构回退诊断。
pub(super) fn slice(s: &[Value], start: usize, end: usize) -> R<Spans> {
    slice_span_dicts(s, start as isize, Some(end as isize)).map_err(|e| {
        let message=e.to_string();
        if message!="hyperlink span url is unsafe or malformed"{return message}
        let mut errors=Vec::new();
        for (i,v) in s.iter().enumerate(){
            if v["type"]!="hyperlink"{continue}
            let Some(url)=v["url"].as_str()else{continue};
            if docvortex_schema::sanitize_hyperlink_target(url,docvortex_schema::LinkPolicy::INLINE).is_none(){
                let input=ucd::repr(url);
                let input=if input.chars().count()>50{format!("{}...{}",input.chars().take(25).collect::<String>(),input.chars().skip(input.chars().count()-24).collect::<String>())}else{input};
                errors.push(format!("{i}.hyperlink.url\n  Value error, {message} [type=value_error, input_value={input}, input_type=str]\n    For further information visit https://errors.pydantic.dev/2.14/v/value_error"))
            }
        }
        if errors.is_empty(){return message}
        format!("{} validation error{} for list[tagged-union[TextSpan,EquationInlineSpan,CodeInlineSpan,HyperlinkSpan]]\n{}",errors.len(),if errors.len()==1{""}else{"s"},errors.join("\n"))
    })
}
/// 将物理行折叠到语义段落，合并断词时保留原链接与强调范围。
pub(super) fn fold(spans: &[Value]) -> R<Spans> {
    if let [v] = spans
        && v["type"] == "text"
    {
        let styles: Vec<InlineStyle> =
            serde_json::from_value(v["styles"].clone()).unwrap_or_default();
        return Ok(text_spans(
            &merge_text_line_contents(split_lines(string(&v["content"]))),
            &styles,
        ));
    }
    let text = inline_span_plain_text(spans);
    let mut result = vec![];
    let mut cursor = 0;
    for line in text.split(['\n', '\r']) {
        let content = line.trim_matches(is_space);
        let start = cursor + line.chars().take_while(|&v| is_space(v)).count();
        cursor += line.chars().count() + 1;
        if content.is_empty() {
            continue;
        }
        let fragment = slice(spans, start, start + content.chars().count())?;
        if !result.is_empty() {
            let previous = inline_span_plain_text(&result);
            let (prefix, sep) = resolve_text_line_boundary(&previous, content);
            result = slice(&result, 0, prefix.chars().count())?;
            append_text_span(&mut result, sep, &[]);
        }
        extend_inline_spans(&mut result, fragment)
    }
    Ok(result)
}
/// 标记表格保留链接、行内数学和可映射到单元 HTML 的强调属性。
pub(super) fn html(spans: &[Value]) -> String {
    let mut out = String::new();
    for v in spans {
        let content = &v["content"];
        match string(&v["type"]) {
            "hyperlink" => out.push_str(&format!(
                "<a href=\"{}\">{}</a>",
                escape_html(string(&v["url"]), true),
                html(array(content))
            )),
            "equation_inline" => {
                out.push_str(&format!("<eq>{}</eq>", escape_html(string(content), true)))
            }
            _ => {
                let mut s = escape_html(string(content), true);
                for (style, tag) in [
                    ("bold", "b"),
                    ("italic", "i"),
                    ("superscript", "sup"),
                    ("subscript", "sub"),
                ] {
                    if array(&v["styles"]).iter().any(|k| k == style) {
                        s = format!("<{tag}>{s}</{tag}>")
                    }
                }
                out.push_str(&s)
            }
        }
    }
    out
}
/// 嵌入 MathML 的完整子树必须可读。未知元素由后续备用内容处理。
fn embedded(node: &Node) -> Option<String> {
    for data in &node.mathml {
        let decoded;
        let s = if matches!(data.get(..2), Some([255, 254] | [254, 255])) {
            let Ok(text) = docvortex_common::encoding::strict_utf16(data) else {
                continue;
            };
            decoded = text;
            decoded.as_str()
        } else if let Ok(text) = std::str::from_utf8(data) {
            text
        } else {
            continue;
        };
        let Ok(doc) = roxmltree::Document::parse(s) else {
            continue;
        };
        let root = doc.root_element();
        for m in root.descendants().filter(|v| {
            v.is_element()
                && v.tag_name().name() == "math"
                && (root.tag_name().name() != "math" || *v == root)
        }) {
            if m.descendants().filter(|v| v.is_element()).all(|v| {
                matches!(
                    v.tag_name().name(),
                    "math"
                        | "semantics"
                        | "annotation"
                        | "annotation-xml"
                        | "mrow"
                        | "mstyle"
                        | "mpadded"
                        | "mphantom"
                        | "mi"
                        | "mn"
                        | "mo"
                        | "mtext"
                        | "mspace"
                        | "mfrac"
                        | "msqrt"
                        | "mroot"
                        | "msup"
                        | "msub"
                        | "msubsup"
                        | "mover"
                        | "munder"
                        | "munderover"
                        | "mfenced"
                        | "mtable"
                        | "mtr"
                        | "mlabeledtr"
                        | "mtd"
                )
            }) && let Some(value) = mathml_to_latex(m).filter(|v| !v.is_empty())
            {
                return Some(strip_formula_delimiters(&value).to_string());
            }
        }
    }
    None
}

impl Assembler<'_> {
    /// 从独立标记或已接受的原字组中取文本。公式试读不能消耗段落的替代文字。
    pub(super) fn object_spans(&mut self, objects: &[&Object], isolated: bool) -> Spans {
        let mut seen = HashSet::new();
        let mut spans = vec![];
        for obj in objects {
            if let Some(m) = obj.marks.iter().find(|m| m.2.is_some()) {
                let key = (m.6, m.7.clone());
                let fresh = if isolated {
                    seen.insert(key)
                } else {
                    self.pending.actual_members.insert(obj.index);
                    let old = self.actual.contains(&key);
                    self.pending.actual_groups.insert(key) && !old
                };
                let styles = obj.chars.first().map(font).unwrap_or_default();
                if fresh {
                    append_text_span(&mut spans, m.2.as_deref().unwrap_or_default(), &styles)
                }
                let suffix = obj
                    .chars
                    .iter()
                    .rev()
                    .take_while(|c| c.is_generated == Some(true) && !visible(c))
                    .count();
                for c in &obj.chars[obj.chars.len() - suffix..] {
                    if !self.spaces.contains(&c.char_idx) {
                        append_text_span(&mut spans, &c.text, &styles)
                    }
                }
                continue;
            }
            for c in &obj.chars {
                if self.spaces.contains(&c.char_idx) || c.text == "\0" || c.text.is_empty() {
                    continue;
                }
                let s = c.text.replace("\r\n", "\n").replace('\r', "\n");
                append_text_span(&mut spans, &s, &font(c))
            }
        }
        for v in &mut spans {
            v["content"] = clean_pdf_text(string(&v["content"]), true, false)
                .replace('\u{ad}', "")
                .into()
        }
        spans.retain(|v| !string(&v["content"]).is_empty());
        spans
    }
    /// 结构子树形式的 MathML 从叶节点解析原字；只接受合法 XML 角色名。
    fn math_element(&mut self, n: &Node, out: &mut String) -> R<()> {
        let name = &n.role;
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(format!("Invalid tag name '{name}'"));
        }
        out.push('<');
        out.push_str(name);
        out.push('>');
        if let Some(s) = &n.actual_text {
            out.push_str(&escape_html(s, false))
        } else if matches!(name.as_str(), "mi" | "mn" | "mo" | "mtext") {
            let objects = self.objects(n)?;
            let text = inline_span_plain_text(&self.object_spans(&objects, true));
            out.push_str(&escape_html(text.trim_matches(is_space), false))
        }
        for child in n.nodes() {
            self.math_element(child, out)?
        }
        out.push_str("</");
        out.push_str(name);
        out.push('>');
        Ok(())
    }
    /// 首选嵌入的可读数学标记，次选结构树中的数学子节点，按身份缓存结论。
    pub(super) fn formula(&mut self, n: &Node) -> R<Option<String>> {
        if let Some(value) = self.formulas.get(&n.identity) {
            return Ok(value.clone());
        }
        let mut value = embedded(n);
        if value.is_none()
            && let Some(math) = n.nodes().find(|v| v.role == "math")
        {
            let mut s = String::new();
            self.math_element(math, &mut s)?;
            value = roxmltree::Document::parse(&s)
                .ok()
                .and_then(|doc| mathml_to_latex(doc.root_element()))
                .map(|v| strip_formula_delimiters(&v).to_owned());
        }
        let value = value.filter(|v| !v.is_empty());
        self.formulas.insert(n.identity.clone(), value.clone());
        Ok(value)
    }
    /// 从标记字形或明确的替代文本构建语义行内节点，装饰及基线变化只作用于纯文字。
    pub(super) fn spans(&mut self, n: &Node) -> R<Spans> {
        let objects = self.objects(n)?;
        if n.role == "Formula"
            && let Some(latex) = self.formula(n)?
        {
            return Ok(vec![json!({"type":"equation_inline","content":latex})]);
        }
        let mut out = vec![];
        if let Some(text) = &n.actual_text
            && !objects.is_empty()
        {
            out = text_spans(text, &[])
        } else {
            for child in &n.children {
                match child {
                    Child::Node(v) => extend_inline_spans(&mut out, self.spans(v)?),
                    Child::Content(c) => {
                        if let Some(m) = self.referenced(c) {
                            extend_inline_spans(&mut out, self.object_spans(&m, false))
                        }
                    }
                }
            }
        }
        if n.role == "Link" {
            let target = n
                .references_to_content()
                .filter_map(|r| {
                    self.page
                        .annotations
                        .get(r.object_id.as_ref()?)?
                        .1
                        .as_deref()
                })
                .find(|s| !s.is_empty());
            let mut linked = vec![];
            append_hyperlink_span(&mut linked, out, target);
            return Ok(linked);
        }
        if out.is_empty() && n.role == "Formula" && !objects.is_empty() {
            return Ok(text_spans(
                n.actual_text
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or(n.alt.as_deref())
                    .unwrap_or_default(),
                &[],
            ));
        }
        let mut styles = vec![];
        match n.role.as_str() {
            "Strong" => styles.push("bold"),
            "Em" => styles.push("italic"),
            _ => {}
        }
        if let Some(v) = n.attributes.get("Layout") {
            match string(&v["TextDecorationType"]) {
                "/Underline" => styles.push("underline"),
                "/LineThrough" => styles.push("strikethrough"),
                _ => {}
            }
            if let Some(shift) = v["BaselineShift"].as_f64().filter(|v| *v != 0.) {
                styles.push(if shift > 0. {
                    "superscript"
                } else {
                    "subscript"
                })
            }
        }
        if !styles.is_empty() {
            for v in out.iter_mut().filter(|v| v["type"] == "text") {
                let mut s = array(&v["styles"]).to_vec();
                for &style in &styles {
                    if !s.iter().any(|k| k == style) {
                        s.push(style.into())
                    }
                }
                v["styles"] = s.into()
            }
        }
        Ok(out)
    }
    /// 构建保留逻辑节点身份的局部块。图与表的视觉范围排除子标题和注释，便于后续隔离绘制。
    pub(super) fn block(
        &mut self,
        n: &Node,
        kind: &str,
        content: Value,
        logical: Option<&str>,
        members: &[&Object],
    ) -> R<Value> {
        let mut excluded = HashSet::new();
        if matches!(kind, "image" | "table") {
            for child in n
                .nodes()
                .filter(|v| matches!(v.role.as_str(), "Caption" | "Note" | "FENote"))
            {
                excluded.extend(self.objects(child)?.iter().map(|v| v.index))
            }
        }
        let members = members
            .iter()
            .copied()
            .filter(|v| !excluded.contains(&v.index))
            .collect::<Vec<_>>();
        let b = bounds(&members)
            .and_then(|v| normalized(v, self.page.size))
            .ok_or_else(|| format!("No content geometry for {}", n.identity))?;
        let mut out = json!({"type":kind,"content":content,"bbox":b,"_pdf_structure":{"node_id":n.identity,"logical_id":logical.unwrap_or(&n.identity),"order":n.order},"_paragraph_boundary":true});
        if matches!(
            kind,
            "text" | "paragraph_title" | "doc_title" | "page_footnote" | "ref_text"
        ) {
            out["lines"] = json!([{"bbox":b}])
        }
        if matches!(kind, "image" | "equation") {
            out[KEY]["members"] = json!(members.iter().map(|v| v.index).collect::<Vec<_>>())
        }
        if self.layout {
            if !matches!(kind, "list" | "index" | "table") {
                retain(
                    &mut out,
                    members.iter().flat_map(|m| &m.chars).filter_map(glyph),
                )
            }
            if matches!(n.role.as_str(), "P" | "BlockQuote" | "Quote") && kind == "text" {
                self.body.extend(
                    members
                        .iter()
                        .flat_map(|m| m.chars.iter().map(|c| c.char_idx)),
                )
            }
        }
        Ok(out)
    }
}
