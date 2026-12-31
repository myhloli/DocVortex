//! 保留每个普通段落的样式语义，按实际输出顺序构造目录和列表。
use super::*;
use docvortex_common::{assets::escape_html, content::spans::*, unicode::is_digit};
impl Visual {
    /// 可编辑图表的预览即使带公式提示也仍作为预览序列化。
    pub fn formula(&self) -> Option<&str> {
        self.chart
            .is_none()
            .then(|| self.picture.as_ref()?.latex.as_deref())
            .flatten()
            .filter(|s| !s.is_empty())
    }
    /// 表外图表、公式和图片各自形成独立块。
    pub fn block(&self) -> Option<Value> {
        if let Some(tex) = self.formula() {
            return Some(json!({"type":"equation","content":tex}));
        }
        let uri = self.picture.as_ref().and_then(Picture::uri);
        if let Some(chart) = &self.chart {
            let mut v = json!({"type":"chart","content":chart});
            if let Some(image) = uri {
                v["image_base64"] = image.into()
            }
            Some(v)
        } else {
            uri.map(|img| json!({"type":"image","image_base64":img}))
        }
    }
    /// 在表格 HTML 中先放预览，再放图表数据表。
    pub fn html(&self, out: &mut String) {
        if let Some(tex) = self.formula() {
            out.push_str(&format!("<eq>{}</eq>", escape_html(tex, false)));
            return;
        }
        if let Some(uri) = self.picture.as_ref().and_then(Picture::uri) {
            out.push_str(&format!(r#"<img src="{}"/>"#, escape_html(&uri, true)))
        }
        if let Some(chart) = &self.chart {
            out.push_str(chart)
        }
    }
}
impl Run {
    /// 将相邻文字段与独立公式交替传入行内渲染器。
    fn segments(mut runs: &[Self], mut emit: impl FnMut(Vec<Segment>, Option<String>)) {
        while !runs.is_empty() {
            let n = runs.iter().take_while(|r| !r.formula).count();
            let parts = runs[..n]
                .iter()
                .filter(|r| !r.text.is_empty())
                .map(|r| Segment::new(&r.text, r.font.styles(), r.link.as_deref()))
                .collect();
            let tex = runs
                .get(n)
                .map(|r| r.text.replace('<', "\\lt ").replace('>', "\\gt "));
            emit(parts, tex);
            runs = runs.get(n + 1..).unwrap_or_default()
        }
    }
    /// 行内公式前后的文字独立分组，首尾空白最后按跨度切片。
    pub fn spans(runs: &[Self]) -> Result<Vec<Value>> {
        let mut out = vec![];
        Self::segments(runs, |parts, tex| {
            let trim = out.is_empty();
            if !parts.is_empty() {
                extend_inline_spans(&mut out, rich::spans(parts, trim))
            }
            if let Some(tex) = tex {
                append_equation_span(&mut out, &tex)
            }
        });
        strip_span_dicts(&out)
    }
    /// 表内普通段保留边缘空格，列表只裁剪首组文字。
    pub fn html(runs: &[Self], trim: bool) -> String {
        let mut out = String::new();
        Self::segments(runs, |parts, tex| {
            if !parts.is_empty() {
                out.push_str(&rich::html(parts, trim && out.is_empty()))
            }
            if let Some(tex) = tex {
                out.push_str(&format!("<eq>{}</eq>", escape_html(&tex, false)))
            }
        });
        out
    }
}
impl Paragraph {
    /// 正文比较与代码块忽略引用标记。
    pub fn plain(&self) -> String {
        self.runs
            .iter()
            .filter(|r| !r.comment)
            .map(|r| r.text.as_str())
            .collect()
    }
    /// 目录页码仅在独立数字 run 或制表符后的行尾位置删除。
    fn toc_spans(&self) -> Result<Vec<Value>> {
        static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*\d+\s*$").unwrap());
        static END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\t+\s*\d+\s*$").unwrap());
        let mut runs = self
            .runs
            .iter()
            .filter(|r| !r.comment)
            .cloned()
            .collect::<Vec<_>>();
        while runs.last().is_some_and(|r| NUM.is_match(&r.text)) {
            runs.pop();
        }
        if let Some(r) = runs.last_mut()
            && let Some(m) = END.find(&r.text)
        {
            r.text.truncate(m.start());
            r.formula = false
        }
        Run::spans(&runs)
    }
    /// 普通正文和标题均可包含公式。没有普通字符的纯公式按块输出。
    fn blocks(&self, page: &mut Vec<Value>) -> Result<()> {
        let mut content = Run::spans(&self.runs)?;
        if (self.title || self.heading.is_some())
            && let Some(info) = &self.list
            && !info.label.is_empty()
        {
            let mut prefix = text_spans(&format!("{} ", info.label), &[]);
            prefix.append(&mut content);
            content = prefix
        }
        if !self.title
            && self.heading.is_none()
            && !self.caption
            && !self.code
            && self.runs.iter().any(|r| r.formula)
            && self
                .runs
                .iter()
                .all(|r| r.formula || r.text.trim().is_empty())
        {
            page.extend(
                self.runs
                    .iter()
                    .filter(|r| r.formula)
                    .map(|r| json!({"type":"equation","content":r.text})),
            )
        } else if !content.is_empty() {
            let mut block = if self.title {
                json!({"type":"doc_title","level":1,"content":content})
            } else if let Some(level) = self.heading {
                json!({"type":"paragraph_title","level":(level+1).clamp(2,6),"is_numbered_style":false,"content":content})
            } else if self.caption {
                json!({"type":"caption","content":content})
            } else if self.code {
                json!({"type":"code","content":self.plain()})
            } else {
                json!({"type":"text","content":content})
            };
            if let Some(anchor) = &self.anchor
                && (self.title
                    || self.heading.is_some()
                    || block["type"] != "code" && self.runs.iter().any(|r| r.comment))
            {
                block["anchor"] = anchor.as_str().into()
            }
            page.push(block)
        }
        page.extend(self.images.iter().filter_map(Visual::block));
        Ok(())
    }
}
pub enum Element<'a> {
    Paragraph(&'a Paragraph),
    Table(String),
    Floating(Visual),
}
use crate::rich::ListPath as Stack;
impl Stack {
    /// 显式补齐中间层级，路径使用下标以容许独立图片夹在两个列表项之间。
    fn append_doc(&mut self, page: &mut Vec<Value>, p: &Paragraph) -> Result<()> {
        let toc = p.toc.is_some();
        let item = p.list.as_ref().filter(|_| !toc);
        let mut content = if toc {
            p.toc_spans()?
        } else {
            Run::spans(&p.runs)?
        };
        for tex in p.images.iter().filter_map(Visual::formula) {
            append_equation_span(&mut content, tex)
        }
        if content.is_empty() && (toc || p.images.is_empty()) {
            return Ok(());
        }
        let level = p.toc.unwrap_or_else(|| item.unwrap().level).min(8);
        let id = item.map(|v| v.id);
        let start = item.and_then(|v| v.start);
        let parent = self.group(page, id.map(i64::from), level, start);
        if !content.is_empty() {
            let mut leaf = json!({"type":"text","content":content});
            if toc {
                let anchor = p
                    .runs
                    .iter()
                    .filter(|r| !r.comment)
                    .find_map(|r| {
                        r.link
                            .as_deref()?
                            .strip_prefix('#')
                            .filter(|s| !s.is_empty())
                    })
                    .or(p.anchor.as_deref());
                if let Some(name) = anchor {
                    leaf["anchor"] = name.into()
                }
            } else if let Some(info) = item
                && !info.label.is_empty()
            {
                leaf["list_label"] = info.label.as_str().into()
            }
            parent.push(leaf)
        }
        Ok(())
    }
}
/// 一节对应一页，非连续的目录和列表组各自重新开始。
pub fn page(items: Vec<Element<'_>>) -> Result<Vec<Value>> {
    let mut stack = Stack::default();
    let mut page = vec![];
    for e in items {
        if let Element::Paragraph(p) = e
            && (p.toc.is_some() || p.list.is_some() && !p.title && p.heading.is_none())
        {
            if p.toc.is_some() != stack.id.is_none() {
                stack = Stack::default()
            }
            stack.append_doc(&mut page, p)?;
            page.extend(
                p.images
                    .iter()
                    .filter(|img| img.formula().is_none())
                    .filter_map(Visual::block),
            );
            continue;
        }
        stack = Stack::default();
        match e {
            Element::Paragraph(p) => p.blocks(&mut page)?,
            Element::Floating(img) => page.extend(img.block()),
            Element::Table(html) => page.push(json!({"type":"table","content":html})),
        }
    }
    Ok(page)
}
/// 页眉、页脚和页注按可见正文去重，过滤单纯的页码。
pub fn auxiliary(page: &mut Vec<Value>, kind: &str, items: &[Paragraph]) -> Result<()> {
    let mut seen = HashSet::new();
    for p in items {
        let content = Run::spans(&p.runs)?;
        let plain = p.plain();
        let text = plain.trim();
        if content.is_empty()
            || !text.is_empty() && text.chars().all(is_digit)
            || !seen.insert(inline_span_plain_text(&content))
        {
            continue;
        }
        page.push(json!({"type":kind,"content":content}))
    }
    Ok(())
}

/// 补充平面数学字符在正文和表格预览中都保持原值。
#[test]
fn supplementary_formula_spans() {
    let eq = Run {
        formula: true,
        text: "𝒙".to_owned(),
        ..Run::default()
    };
    let runs = [
        eq.clone(),
        Run {
            text: "中文".to_owned(),
            ..Run::default()
        },
        eq,
    ];
    let spans = Run::spans(&runs).unwrap();
    assert_eq!(spans[0]["content"], "𝒙");
    assert_eq!(spans[2]["content"], "𝒙");
    assert_eq!(Run::html(&runs, false), "<eq>𝒙</eq>中文<eq>𝒙</eq>");
}
