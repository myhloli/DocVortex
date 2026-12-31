//! Word 表格用结构化的单元格模型合并行列，再统一序列化。普通图像保留原始载荷。
use super::*;
use crate::images::{serialize_office_image, vector_part};
use base64::{Engine, engine::general_purpose::STANDARD};
use docvortex_common::assets::escape_html;
use std::fmt::Write;
struct Cell {
    width: usize,
    height: usize,
    html: String,
}
struct Row {
    header: bool,
    cells: Vec<Cell>,
}
/// 无跨行合并时按最常见的列总数修复多余的合并宽度，平票采用最早出现的宽度。
fn normalize(rows: &mut [Row]) {
    if rows.iter().any(|r| r.cells.iter().any(|c| c.height > 1)) {
        return;
    }
    let widths = rows
        .iter()
        .map(|row| row.cells.iter().map(|c| c.width).sum::<usize>())
        .collect::<Vec<_>>();
    let mut counts = indexmap::IndexMap::new();
    for &sum in &widths {
        *counts.entry(sum).or_insert(0usize) += 1
    }
    let Some((target, _)) = counts.iter().rev().max_by_key(|(_, count)| *count) else {
        return;
    };
    for (row, total) in rows.iter_mut().zip(widths) {
        let mut excess = total.saturating_sub(*target);
        for c in &mut row.cells {
            let sub = excess.min(c.width - 1);
            c.width -= sub;
            excess -= sub;
            if excess == 0 {
                break;
            }
        }
    }
}
/// 输出原版属性顺序和表头分组，空单元格也保留实际位置。
fn markup(rows: Vec<Row>) -> String {
    let header = rows.iter().take_while(|r| r.header).count();
    let mut out = String::from("<table>");
    if header > 0 {
        out.push_str("<thead>")
    }
    let count = rows.len();
    for (i, row) in rows.into_iter().enumerate() {
        if i == header && header > 0 {
            out.push_str("</thead><tbody>")
        }
        let tag = if i < header { "th" } else { "td" };
        out.push_str("<tr>");
        for cell in row.cells {
            let _ = write!(out, "<{tag}");
            if cell.width > 1 {
                let _ = write!(out, " colspan=\"{}\"", cell.width);
            }
            if cell.height > 1 {
                let _ = write!(out, " rowspan=\"{}\"", cell.height);
            }
            let _ = write!(out, ">{}</{tag}>", cell.html);
        }
        out.push_str("</tr>")
    }
    if header > 0 {
        out.push_str(if header == count {
            "</thead>"
        } else {
            "</tbody>"
        })
    }
    out.push_str("</table>");
    out
}
/// 只接受带确定目标标题标签的嵌入段落样式映射，不注入自定义 HTML。
pub(super) fn heading_map(pkg: &Package<'_>) -> HashMap<String, String> {
    static MAP: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^p\[style-name=['"]([^'"]+)['"]\]\s*=>\s*(h[1-6])(?::fresh)?$"#).unwrap()
    });
    let Some(data) = pkg.optional("mammoth/style-map", 1 << 20) else {
        return HashMap::new();
    };
    String::from_utf8_lossy(&data)
        .lines()
        .filter_map(|line| {
            let m = MAP.captures(line.trim())?;
            Some((m[1].to_lowercase(), m[2].into()))
        })
        .collect()
}
/// 统一关闭遇到正文或嵌套表格时尚未闭合的列表。
fn close_list(out: &mut String, stack: &mut Vec<&str>, keep: usize) {
    while stack.len() > keep {
        let _ = write!(out, "</li></{}>", stack.pop().unwrap());
    }
}
/// 连续列表项共用父标签，深层条目挂到上一个列表项。
fn list_item(
    out: &mut String,
    stack: &mut Vec<&'static str>,
    level: usize,
    tag: &'static str,
    s: &str,
) {
    let level = level.min(stack.len()).min(8);
    close_list(out, stack, level + 1);
    if stack.get(level) == Some(&tag) {
        out.push_str("</li><li>")
    } else {
        close_list(out, stack, level);
        stack.push(tag);
        let _ = write!(out, "<{tag}><li>");
    }
    out.push_str(s);
}
/// 普通表格只保留直接声明的基本文字格式。
fn table_styles(r: Node<'_, '_>) -> Vec<S> {
    let Some(pr) = r.child("rPr") else {
        return vec![];
    };
    let mut styles = vec![];
    for (prop, s) in [
        ("b", S::Bold),
        ("i", S::Italic),
        ("strike", S::Strikethrough),
    ] {
        if pr.child(prop).is_some_and(styles::enabled) {
            styles.push(s)
        }
    }
    match pr.value("vertAlign") {
        Some("subscript") => styles.push(S::Subscript),
        Some("superscript") => styles.push(S::Superscript),
        _ => (),
    }
    styles
}
/// 普通表格按粗、斜、上下标、删除线的顺序嵌套标签。
fn decorate(mut value: String, styles: &[S]) -> String {
    if value.is_empty() {
        return value;
    }
    for (s, tag) in [
        (S::Strikethrough, "s"),
        (S::Superscript, "sup"),
        (S::Subscript, "sub"),
        (S::Italic, "em"),
        (S::Bold, "strong"),
    ] {
        if styles.contains(&s) {
            value = format!("<{tag}>{value}</{tag}>")
        }
    }
    value
}
impl State<'_, '_> {
    /// 嵌入式公式重建的单元格通过共享图像编码器输出，普通单元格沿用原始位图。
    fn table_image(&mut self, n: Node<'_, '_>, part: &Part, math: bool) -> Result<String> {
        let Some(path) = resources::image_id(n).and_then(|k| part.path(k)) else {
            return Ok(String::new());
        };
        if math && self.preview(n, part)? {
            return Ok(String::new());
        }
        let Some(data) = self.pkg.optional(path, MAX_PART) else {
            return Ok(String::new());
        };
        let mime = self.types.mime(path);
        let probe = self.resources.image.probe(&data, path, mime);
        let uri = if math
            || probe.limited()
            || vector_part("", mime)
            || metafile_render::identify_metafile(&data).is_some()
        {
            serialize_office_image(&data, path, mime, None, probe.limited())
        } else {
            Some(format!("data:{mime};base64,{}", STANDARD.encode(data)))
        };
        let Some(src) = uri else {
            return Ok(String::new());
        };
        let alt = resources::alt(n);
        let desc = if alt.is_empty() && !math {
            String::new()
        } else {
            format!(" alt=\"{}\"", escape_html(alt, true))
        };
        Ok(format!("<img{desc} src=\"{}\"/>", escape_html(&src, true)))
    }
    /// 读取单元格内的文字与公式，保留题注样式、复选框、域结果和安全链接。
    fn inline_table(
        &mut self,
        n: Node<'_, '_>,
        part: &Part,
        p: &Paragraph,
        math: bool,
        depth: usize,
    ) -> Result<String> {
        if depth >= 128 {
            return Err(invalid("Word table inline nesting too deep"));
        }
        let tag = n.name();
        if let Some(m) = self.marker(n, part) {
            return Ok(format!("<a href=\"{}\"><sup>{}</sup></a>", m.url, m.label));
        }
        if matches!(
            tag,
            "rPr"
                | "pPr"
                | "sdtPr"
                | "del"
                | "moveFrom"
                | "rt"
                | "instrText"
                | "delText"
                | "fldSimple"
                | "txbxContent"
        ) {
            return Ok(String::new());
        }
        if tag == "sdt"
            && let Some(boxdef) = n.path(&["sdtPr", "checkbox"])
        {
            return Ok(if boxdef.child("checked").is_some_and(styles::enabled) {
                "<input checked=\"checked\" type=\"checkbox\"/>"
            } else {
                "<input type=\"checkbox\"/>"
            }
            .into());
        }
        if tag == "endnoteReference"
            && let Some(id) = n.number::<i64>("id")
        {
            self.endnote += 1;
            return Ok(format!(
                "<sup><a href=\"#endnote-{id}\" id=\"endnote-ref-{id}\">[{}]</a></sup>",
                self.endnote
            ));
        }
        if matches!(
            tag,
            "oMath"
                | "AlternateContent"
                | "object"
                | "shape"
                | "OLEObject"
                | "drawing"
                | "pict"
                | "blip"
                | "imagedata"
        ) {
            if math {
                let tokens = self.tokens(n, part)?;
                if !tokens.is_empty() {
                    let mut out = String::new();
                    for (kind, text) in tokens {
                        let escaped = escape_html(&text, false);
                        if kind == resources::Kind::Text {
                            out.push_str(&escaped)
                        } else {
                            let _ = write!(out, "<eq>{escaped}</eq>");
                        }
                    }
                    return Ok(out);
                }
            }
            if tag == "AlternateContent" {
                return match n.child("Fallback") {
                    Some(child) => self.inline_table(child, part, p, math, depth + 1),
                    None => Ok(String::new()),
                };
            }
            if resources::picture(n) {
                return self.table_image(n, part, math);
            }
            if matches!(tag, "oMath" | "OLEObject") {
                return Ok(String::new());
            }
        }
        if matches!(
            tag,
            "t" | "sym" | "noBreakHyphen" | "br" | "cr" | "tab" | "ptab"
        ) {
            let mut s = String::new();
            if tag == "noBreakHyphen" && !math {
                s.push('‑')
            } else {
                fields::add_text(n, !math, &mut s)
            }
            return Ok(escape_html(&s, false).replace('\n', "<br/>"));
        }
        if tag == "bookmarkStart" {
            let name = n.attr_s("name");
            if !name.starts_with('_') && !name.is_empty() {
                return Ok(format!("<a id=\"{}\"></a>", escape_html(name, true)));
            }
        }
        let mut s = String::new();
        let target = if math && tag == "hyperlink" {
            Some(fields::link(n, part))
        } else {
            None
        };
        for child in n.children().filter(Node::is_element) {
            let val = self.inline_table(child, part, p, math, depth + 1)?;
            if val.is_empty() {
                continue;
            }
            if let Some(href) = target
                .as_deref()
                .and_then(rich::target)
                .filter(|v| *v != ".")
            {
                let _ = write!(s, "<a href=\"{}\">{val}</a>", escape_html(href, true));
            } else {
                s.push_str(&val)
            }
        }
        if tag == "p" && !math {
            // 只合并本函数生成的相邻同名内联标签，原始用户文本已经转义。
            for boundary in [
                "</strong><strong>",
                "</em><em>",
                "</s><s>",
                "</sup><sup>",
                "</sub><sub>",
            ] {
                if s.contains(boundary) {
                    s = s.replace(boundary, "")
                }
            }
        }
        if s.is_empty() {
            return Ok(s);
        }
        if tag == "r" {
            if math {
                let (styles, _) = self.styles.run(n, p);
                if !s.contains("<eq>") && !s.contains("<img ") {
                    for (k, tag) in [
                        (S::Superscript, "sup"),
                        (S::Subscript, "sub"),
                        (S::Underline, "u"),
                        (S::Bold, "strong"),
                        (S::Italic, "em"),
                        (S::Strikethrough, "s"),
                    ] {
                        if styles.contains(&k) {
                            s = format!("<{tag}>{s}</{tag}>")
                        }
                    }
                }
            } else {
                s = decorate(s, &table_styles(n))
            }
        } else if !math && tag == "hyperlink" {
            let url = fields::link(n, part);
            if let Some(href) = rich::target(&url).filter(|v| *v != ".") {
                s = format!("<a href=\"{}\">{s}</a>", escape_html(href, true))
            }
        }
        Ok(s)
    }
    /// 处理段落列表及嵌套表格，公式单元格由同一语义解码器回填。
    fn cell(&mut self, n: Node<'_, '_>, part: &Part, depth: usize, inject: bool) -> Result<String> {
        let math = inject && !self.tokens(n, part)?.is_empty();
        let mut stack = vec![];
        let mut out = String::new();
        for child in n.children().filter(Node::is_element) {
            if child.name() == "tbl" {
                close_list(&mut out, &mut stack, 0);
                out.push_str(&self.table(child, part, depth + 1)?);
                continue;
            }
            if child.name() != "p" {
                continue;
            }
            let p = self.styles.paragraph(child);
            let inside = self.inline_table(child, part, &p, math, 0)?;
            if inside.is_empty() {
                continue;
            }
            let heading = self
                .table_headings
                .get(&p.label.to_lowercase())
                .cloned()
                .or_else(|| {
                    (p.label == "Heading")
                        .then_some(p.level)
                        .flatten()
                        .filter(|k| (1..=6).contains(k))
                        .map(|k| format!("h{k}"))
                });
            if !math
                && heading.is_none()
                && let Some((_, level, ordered)) = self.numbering.item(&p)
            {
                list_item(
                    &mut out,
                    &mut stack,
                    level.max(0) as usize,
                    if ordered { "ol" } else { "ul" },
                    &inside,
                );
                continue;
            }
            close_list(&mut out, &mut stack, 0);
            let tag = if math {
                "p"
            } else {
                heading.as_deref().unwrap_or("p")
            };
            let _ = write!(out, "<{tag}>{inside}</{tag}>");
        }
        close_list(&mut out, &mut stack, 0);
        Ok(out)
    }
    /// 用稀疏列坐标识别纵向续格，拒绝无界递归与列跨度溢出。
    pub fn table(&mut self, n: Node<'_, '_>, part: &Part, depth: usize) -> Result<String> {
        if depth >= 64 {
            return Err(invalid("Word table nesting too deep"));
        }
        let mut rows: Vec<Row> = vec![];
        let mut above = HashMap::<usize, (usize, usize)>::new();
        // 基线仅对顶层表格补公式。含嵌套行时 HTML 与主表行数不符，整棵表格保留原图片。
        let inject = depth == 0 && n.find("tbl").is_none();
        for tr in n
            .children()
            .filter(|v| v.name() == "tr" && v.path(&["trPr", "del"]).is_none())
        {
            let mut row = Row {
                header: tr.path(&["trPr", "tblHeader"]).is_some_and(styles::enabled),
                cells: vec![],
            };
            let mut next = HashMap::new();
            let mut col = 0usize;
            let mut allow = inject;
            for tc in tr.children().filter(|v| v.name() == "tc") {
                if tc
                    .path(&["tcPr", "vMerge"])
                    .is_some_and(|v| v.val() != Some("restart"))
                {
                    allow = false
                }
            }
            for tc in tr.children().filter(|v| v.name() == "tc") {
                let width = tc
                    .path(&["tcPr", "gridSpan"])
                    .and_then(|v| v.number::<usize>("val"))
                    .unwrap_or(1)
                    .clamp(1, 4_000_000);
                let merge = tc.path(&["tcPr", "vMerge"]);
                if merge.is_some_and(|v| v.val() != Some("restart"))
                    && let Some(&(r, c)) = above.get(&col)
                {
                    rows[r].cells[c].height += 1;
                    next.insert(col, (r, c));
                } else {
                    next.insert(col, (rows.len(), row.cells.len()));
                    row.cells.push(Cell {
                        width,
                        height: 1,
                        html: self.cell(tc, part, depth, allow)?,
                    });
                }
                col = col.saturating_add(width)
            }
            rows.push(row);
            above = next
        }
        normalize(&mut rows);
        Ok(markup(rows))
    }
}
