//! DrawingML 段落继承链、列表和表格富文本。
use super::*;
use crate::slides::{Bullet, Lists};
use docvortex_common::content::spans::{
    append_equation_span, extend_inline_spans, normalize_span_dicts, strip_span_dicts,
};
use docvortex_schema::InlineStyle as S;
use std::fmt::Write;
/// 统一布尔开关的词法形式，未知属性交给继承链。
pub(super) fn toggle(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "t" | "on" => Some(true),
        "0" | "false" | "f" | "off" | "none" => Some(false),
        _ => None,
    }
}
#[derive(Default, Clone, Copy)]
struct Font {
    size: Option<i64>,
    flags: [Option<bool>; 4],
}
impl Font {
    /// 依照由近及远的次序填充未指定的样式。
    fn inherit(&mut self, n: Option<Elem<'_>>) {
        let Some(pr) = n else { return };
        self.size = self.size.or_else(|| {
            pr.number::<i32>("sz")
                .map(|x| (f64::from(x) / 10.).round_ties_even() as i64)
        });
        for (k, flag) in ["b", "i", "u", "strike"].into_iter().zip(&mut self.flags) {
            if flag.is_none()
                && let Some(v) = pr.attr(k)
            {
                *flag = match k {
                    "u" => Some(toggle(v).unwrap_or(true)),
                    "strike" => Some(
                        !v.trim().eq_ignore_ascii_case("noStrike") && toggle(v).unwrap_or(true),
                    ),
                    _ => toggle(v),
                }
            }
        }
    }
    /// 层级项先于该对象的通用文字定义。
    fn bucket(&mut self, root: Option<Elem<'_>>, level: &str) {
        if let Some(n) = root {
            self.inherit(n.path(&[level, "defRPr"]));
            self.inherit(n.path(&["defPPr", "defRPr"]));
        }
    }
    /// 段落、文本框、版式、母版四层的有效文字格式。
    fn paragraph(p: Elem<'_>, s: Shape<'_>, level: &str) -> Self {
        let mut font = Self::default();
        font.inherit(p.path(&["pPr", "defRPr"]));
        font.inherit(p.child("endParaRPr"));
        font.bucket(s.n.path(&["txBody", "lstStyle"]), level);
        font.bucket(
            s.layout.and_then(|n| n.path(&["txBody", "lstStyle"])),
            level,
        );
        font.bucket(s.style, level);
        font
    }
    /// 直接设置的属性可显式关闭继承到的粗体等。
    fn run(mut self, props: Option<Elem<'_>>) -> Self {
        let mut direct = Self::default();
        direct.inherit(props);
        self.size = direct.size.or(self.size);
        for (item, override_value) in self.flags.iter_mut().zip(direct.flags) {
            *item = override_value.or(*item)
        }
        self
    }
    /// 根据固定次序输出可见样式。
    fn styles(self) -> Vec<S> {
        [S::Bold, S::Italic, S::Underline, S::Strikethrough]
            .into_iter()
            .zip(self.flags)
            .filter_map(|(s, on)| (on == Some(true)).then_some(s))
            .collect()
    }
}
/// 区别显式关闭列表与未声明标记，只有段落自身的 startAt 可以触发重启。
fn marker(props: Option<Elem<'_>>, level: usize, explicit: bool) -> Option<Option<Bullet>> {
    let pr = props?;
    if pr.child("buNone").is_some() {
        return Some(None);
    }
    if pr.child("buChar").is_some() {
        return Some(Some(Bullet {
            level,
            ..Default::default()
        }));
    }
    if let Some(auto) = pr.child("buAutoNum") {
        let start = auto.number::<i64>("startAt").filter(|v| *v > 0);
        return Some(Some(Bullet {
            level,
            start,
            ordered: true,
            explicit: explicit && start.is_some(),
        }));
    }
    pr.child("buBlip").map(|_| {
        Some(Bullet {
            level,
            ..Default::default()
        })
    })
}
/// 段落与形状标记优先，版式占位符存在时先采用母版标记。
fn bullet(p: Elem<'_>, shape: Shape<'_>, level: usize, key: &str) -> Option<Bullet> {
    marker(p.child("pPr"), level, true)
        .or_else(|| marker(shape.n.path(&["txBody", "lstStyle", key]), level, false))
        .or_else(|| {
            let layout = shape.layout?;
            marker(shape.style.and_then(|n| n.find(key)), level, false)
                .or_else(|| marker(layout.path(&["txBody", "lstStyle", key]), level, false))
        })
        .unwrap_or_else(|| {
            (level > 0).then_some(Bullet {
                level,
                ..Default::default()
            })
        })
}
/// 优先读取 OMML；无结构时只剥离已有成对的美元分隔符。
pub(super) fn math(n: Elem<'_>) -> Option<String> {
    let formula = if n.name() == "oMath" {
        Some(n)
    } else {
        n.find("oMath")
    };
    if let Some(latex) = formula.and_then(|n| equation::omml(n).or_else(|| equation::slide_math(n)))
    {
        return Some(latex);
    }
    let text = n.text()?.trim();
    let value = ["$$", "$"]
        .into_iter()
        .find_map(|q| text.strip_prefix(q)?.strip_suffix(q))
        .unwrap_or(text)
        .trim();
    (!value.is_empty()).then(|| value.to_owned())
}
/// 单次扫描同时收集页面标题候选所需字号、字重和内联公式。
#[derive(Default)]
struct Text {
    spans: Vec<Value>,
    segments: Vec<Segment>,
    size: Option<i64>,
    all_bold: Option<bool>,
    html: String,
}
impl Text {
    /// 公式节点切开连续文字，避免相同链接在公式两侧被错误合并。
    fn flush(&mut self) -> Result<()> {
        if !self.segments.is_empty() {
            let words = rich::spans(std::mem::take(&mut self.segments), false);
            extend_inline_spans(&mut self.spans, normalize_span_dicts(&words)?)
        }
        Ok(())
    }
    /// 表格逐 run 输出标签，正文保留结构化链接和样式。
    fn read(n: Elem<'_>, shape: Shape<'_>, part: &Part, level: &str, table: bool) -> Result<Self> {
        let mut out = Self::default();
        let font = Font::paragraph(n, shape, level);
        for child in n.children().filter(Node::is_element) {
            match child.name() {
                "br" => {
                    if table {
                        out.html.push_str("<br>")
                    } else {
                        out.segments.push(Segment::new(" ", vec![], None))
                    }
                }
                "m" | "oMath" | "oMathPara" => {
                    if let Some(eq) = math(child) {
                        if table {
                            let _ = write!(out.html, "<eq>{eq}</eq>");
                        } else {
                            out.flush()?;
                            append_equation_span(&mut out.spans, &eq)
                        }
                    }
                }
                "r" | "fld" => {
                    let text = child.child("t").and_then(|v| v.text()).unwrap_or_default();
                    if text.is_empty() {
                        continue;
                    }
                    let (style, link) = if child.name() == "r" {
                        let pr = child.child("rPr");
                        let direct = font.run(pr);
                        let target = pr
                            .and_then(|v| v.child("hlinkClick"))
                            .and_then(opc::relation_id)
                            .and_then(|id| part.rel(id))
                            .map(|rel| rel.reference.trim());
                        if !text.trim().is_empty() {
                            out.size = out.size.max(direct.size);
                            out.all_bold =
                                Some(out.all_bold.unwrap_or(true) && direct.flags[0] == Some(true))
                        }
                        (direct.styles(), target)
                    } else {
                        (vec![], None)
                    };
                    let item = Segment::new(text, style, link);
                    if table {
                        out.html.push_str(&item.html())
                    } else {
                        out.segments.push(item)
                    }
                }
                _ => (),
            }
        }
        out.flush()?;
        if !table {
            out.spans = strip_span_dicts(&out.spans)?
        }
        Ok(out)
    }
}
/// DrawingML 每级定义从 1 起算，段落自身 lvl 从 0 起算。
fn level(p: Elem<'_>) -> (usize, String) {
    let n = p
        .child("pPr")
        .and_then(|v| v.number::<usize>("lvl"))
        .unwrap_or(0)
        .min(63);
    (n, format!("lvl{}pPr", n + 1))
}
/// 每个文本框重置列表状态，跳过空列表项但保留普通空行带来的列表分界。
pub(super) fn paragraphs(
    out: &mut Vec<Value>,
    shape: Shape<'_>,
    part: &Part,
    notes: bool,
) -> Result<()> {
    let Some(body) = shape.n.child("txBody") else {
        return Ok(());
    };
    if notes && (!shape.has_text || matches!(shape.role, Some("sldImg" | "sldNum" | "dt" | "ftr")))
    {
        return Ok(());
    }
    let mut lists = Lists::default();
    let mut base = None;
    for p in body.children().filter(|v| v.name() == "p") {
        let (lvl, key) = level(p);
        let t = Text::read(p, shape, part, &key, false)?;
        let content = t.spans;
        if notes {
            if !content.is_empty() {
                out.push(json!({"type":"page_footnote","content":content}))
            }
            continue;
        }
        if let Some(mut marker) = bullet(p, shape, lvl, &key) {
            if !content.is_empty() {
                marker.level = lvl.saturating_sub(*base.get_or_insert(lvl));
                lists.push(out, marker, content, false)
            }
            continue;
        }
        lists = Lists::default();
        base = None;
        if content.is_empty() {
            continue;
        }
        let mut b = json!({"type":"text","content":content,"_size":t.size,"_bold":t.all_bold.unwrap_or(false)});
        if let Some(role @ ("title" | "ctrTitle" | "subTitle")) = shape.role {
            b["level"] = json!(2);
            b["_role"] = json!(role)
        }
        out.push(b)
    }
    Ok(())
}
/// 表格合并状态只跟踪输入中实际存在的列，不按不可信跨度分配矩阵。
pub(super) fn table(n: Elem<'_>, shape: Shape<'_>, part: &Part) -> Result<String> {
    let mut html = String::from("<table border=\"1\">");
    let rows = n
        .children()
        .filter(|v| v.name() == "tr")
        .collect::<Vec<_>>();
    let max_columns = rows
        .iter()
        .map(|r| r.children().filter(|c| c.name() == "tc").count())
        .max()
        .unwrap_or(0);
    let mut occupied = vec![0usize; max_columns];
    for (r, row) in rows.into_iter().enumerate() {
        html.push_str("\n  <tr>");
        let tag = if r == 0 { "th" } else { "td" };
        for (c, cell) in row.children().filter(|v| v.name() == "tc").enumerate() {
            if occupied[c] > r {
                continue;
            }
            let height = cell.number::<usize>("rowSpan").unwrap_or(1).max(1);
            let width = cell.number::<usize>("gridSpan").unwrap_or(1).max(1);
            occupied[c..c.saturating_add(width).min(max_columns)].fill(r.saturating_add(height));
            let _ = write!(html, "\n    <{tag}");
            if height > 1 {
                let _ = write!(html, " rowspan=\"{height}\"");
            }
            if width > 1 {
                let _ = write!(html, " colspan=\"{width}\"");
            }
            let mut lines = vec![];
            if let Some(body) = cell.child("txBody") {
                for p in body.children().filter(|v| v.name() == "p") {
                    lines.push(Text::read(p, shape, part, &level(p).1, true)?.html)
                }
            }
            let _ = write!(html, ">{}</{tag}>", lines.join("<br>").trim());
        }
        html.push_str("\n  </tr>")
    }
    html.push_str("\n</table>");
    Ok(html)
}
