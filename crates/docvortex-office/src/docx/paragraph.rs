//! Word 正文与目录。分节前后的空段落、列表、标题采用相同的段内内容生成路径。
use super::*;
use resources::{Kind, Tokens};
pub(super) struct Text {
    pub raw: String,
    parts: Vec<Segment>,
    equations: Tokens,
    style: Paragraph,
}
impl Text {
    /// 域、链接或修订导致可见文本不同时直接保留格式化结果，避免错位插入公式。
    pub fn content(mut self, notes: Option<&Notes>, trim: bool) -> Result<Vec<Value>> {
        if let Some(notes) = notes {
            self.parts
                .retain(|v| v.link.as_ref().is_none_or(|u| !notes.is_reference(u)))
        }
        let spans = normalize_span_dicts(&rich::spans(self.parts, false))?;
        if !self.equations.is_empty() && inline_span_plain_text(&spans) == self.raw {
            let mut out = vec![];
            let mut pos = 0;
            for (kind, s) in self.equations {
                if kind != Kind::Text {
                    append_equation_span(&mut out, &s);
                    continue;
                }
                let end = pos + s.chars().count() as isize;
                extend_inline_spans(&mut out, slice_span_dicts(&spans, pos, Some(end))?);
                pos = end;
            }
            return strip_span_dicts(&out);
        }
        if trim {
            strip_span_dicts(&spans)
        } else {
            Ok(spans)
        }
    }
}
/// 仅空段的全零连续节边距属于布局标记。
fn layout_only(p: Node<'_, '_>, raw: &str) -> bool {
    let Some(s) = p.path(&["pPr", "sectPr"]) else {
        return false;
    };
    raw.trim().is_empty()
        && !p.descendants().any(resources::picture)
        && s.value("type").is_none_or(|v| v == "continuous")
        && s.child("pgMar").is_some_and(|m| {
            ["header", "footer", "top", "bottom", "left", "right"]
                .iter()
                .all(|k| m.attr(k).is_none_or(|v| v == "0"))
        })
}
/// 文本自带的十进制章节号可以降低过深的目录层级。
fn toc_level(level: i64, s: &str) -> i64 {
    let prefix = s
        .trim()
        .split(|c: char| !c.is_ascii_digit() && c != '.')
        .next()
        .unwrap_or("");
    if prefix.contains('.') && prefix.split('.').all(|v| !v.is_empty()) {
        level.min(prefix.matches('.').count() as i64)
    } else {
        level
    }
}
/// 原版只在确实存在目标时写出 anchor。
fn anchored(mut v: Value, name: Option<String>) -> Value {
    if let Some(s) = name {
        v["anchor"] = Value::String(s)
    }
    v
}
impl State<'_, '_> {
    /// 同时保留未去空白的普通文本和内嵌公式的位置序列。
    pub fn read_text(&mut self, p: Node<'_, '_>, part: &Part) -> Result<Text> {
        let style = self.styles.paragraph(p);
        let (raw, parts) = fields::read(self, p, &style, part);
        let mut equations = self.tokens(p, part)?;
        if !equations.is_empty()
            && equations
                .iter()
                .filter(|v| v.0 == Kind::Text)
                .map(|t| t.1.as_str())
                .collect::<String>()
                != raw
        {
            equations.clear()
        }
        Ok(Text {
            raw,
            parts,
            equations,
            style,
        })
    }
    /// 连续目录组的层级基准只作用于当前组。
    fn reset_index(&mut self) {
        self.index = Stack::default();
        self.base = None
    }
    /// 索引分组内去除脚注与批注，不让目录引用改变正文编号。
    fn index_item(&mut self, t: Text, level: i64, anchor: Option<String>) -> Result<()> {
        let spans = t.content(Some(&self.notes), true)?;
        if spans.is_empty() {
            return Ok(());
        }
        let item = anchored(json!({"type":"text","content":spans}), anchor);
        self.index.push(
            self.pages.last_mut().unwrap(),
            0,
            level,
            json!({"type":"index","content":[],"ilevel":level}),
            item,
        )
    }
    /// 处理目录控件和普通结构化内容控件。
    pub fn control(&mut self, n: Node<'_, '_>, part: &Part) -> Result<()> {
        static FLAT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^(?:[图表][\d\s.]|(?i:Figure|Table)\s+\d)").unwrap());
        let Some(content) = n.find("sdtContent") else {
            return Ok(());
        };
        let props = n.child("sdtPr");
        let gallery = props
            .and_then(|v| v.find("docPartGallery"))
            .and_then(|v| v.val())
            .unwrap_or("");
        let tag = props
            .and_then(|v| v.value("tag"))
            .unwrap_or("")
            .to_lowercase()
            .replace(' ', "");
        let toc = gallery.contains("Table of Contents")
            || gallery.to_lowercase().contains("toc")
            || tag.contains("toc")
            || tag.contains("contents")
            || content
                .children()
                .filter(|n| n.name() == "p")
                .take(5)
                .any(|p| self.styles.paragraph(p).toc.is_some());
        let mut items = vec![];
        let mut figures = 0;
        for p in content.descendants().filter(|p| p.name() == "p") {
            if !toc {
                self.paragraph(p, part)?;
                continue;
            }
            let t = self.read_text(p, part)?;
            if t.raw.trim().is_empty() {
                continue;
            }
            if FLAT.is_match(t.raw.trim()) {
                figures += 1
            }
            items.push((t, self.anchors.target(p)))
        }
        if toc {
            self.reset_index();
            let flat = figures * 2 > items.len();
            for (t, anchor) in items {
                let level = if flat {
                    0
                } else {
                    toc_level(t.style.toc.unwrap_or(0), &t.raw)
                };
                self.index_item(t, level, anchor)?
            }
            self.reset_index()
        }
        Ok(())
    }
    /// 分节符所在空段归入下一页，有文本的段落先输出再分页。
    pub fn paragraph(&mut self, p: Node<'_, '_>, part: &Part) -> Result<()> {
        let t = self.read_text(p, part)?;
        let section = p.find("sectPr").is_some() && !layout_only(p, &t.raw);
        let before = t.raw.is_empty();
        if section && before {
            self.new_page()
        }
        self.emit(p, t)?;
        if section && !before {
            self.new_page()
        }
        Ok(())
    }
    /// 根据样式和编号信息选择正文、标题、题注、独立公式或列表。
    fn emit(&mut self, p: Node<'_, '_>, t: Text) -> Result<()> {
        if let Some(l) = t.style.toc {
            let anchor = self.anchors.target(p);
            if t.raw.trim().is_empty() || anchor.is_some() || self.index.id.is_some() {
                self.list = Stack::default();
                if !t.raw.trim().is_empty() {
                    let level = toc_level((l - *self.base.get_or_insert(l)).max(0), &t.raw);
                    self.index_item(t, level, anchor)?
                }
                return Ok(());
            }
        }
        self.reset_index();
        let anchor = self.anchors.bookmark(p);
        let item = self.numbering.item(&t.style);
        if let Some((id, level, ordered)) = item.filter(|_| !t.style.title()) {
            let heading = self.numbering.headings.contains(&id);
            let content = t.content(None, !heading)?;
            if heading {
                self.list = Stack::default();
                if !content.is_empty() {
                    self.page().push(anchored(json!({"type":"paragraph_title","level":level.saturating_add(2),"is_numbered_style":ordered,"content":content}),anchor))
                }
            } else if !content.is_empty() {
                let mut group = json!({"type":"list","attribute":if ordered{"ordered"}else{"unordered"},"content":[],"ilevel":level});
                if ordered {
                    group["start"] = json!(self.numbering.advance(id, level))
                }
                self.list.push(
                    self.pages.last_mut().unwrap(),
                    id,
                    level,
                    group,
                    json!({"type":"text","content":content}),
                )?
            }
            return Ok(());
        }
        if t.style.num.id.is_none() && !t.style.title() {
            self.list = Stack::default()
        }
        let label = t.style.label.as_str();
        let mut block = if label == "Title" {
            json!({"type":"doc_title","level":1})
        } else if label.contains("Heading") {
            json!({"type":"paragraph_title","level":t.style.level.unwrap_or(1).saturating_add(1).max(2),"is_numbered_style":item.is_some_and(|v|v.2)})
        } else if !t.equations.is_empty() && t.raw.trim().is_empty() {
            let latex = t
                .equations
                .iter()
                .filter(|v| v.0 != Kind::Text)
                .map(|v| v.1.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            self.page().push(json!({"type":"equation","content":latex}));
            return Ok(());
        } else if t.equations.is_empty()
            && !matches!(
                label,
                "Paragraph"
                    | "Normal"
                    | "Subtitle"
                    | "Author"
                    | "DefaultText"
                    | "ListParagraph"
                    | "ListBullet"
                    | "Quote"
            )
            && p.descendants()
                .any(|n| n.name() == "instrText" && n.text().is_some_and(|v| v.contains("SEQ")))
        {
            json!({"type":"caption"})
        } else {
            json!({"type":"text"})
        };
        let spans = t.content(None, block["type"] == "text")?;
        if !spans.is_empty() {
            block["content"] = Value::Array(spans);
            self.page().push(anchored(block, anchor))
        }
        Ok(())
    }
}
