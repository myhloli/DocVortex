//! ODT 与 ODP 保留表内图片，ODS 将可视对象移到区域块之后单独输出。
use super::*;
use std::fmt::Write;
impl Parser<'_, '_, '_, '_> {
    /// 将复杂内容附在其关联段落后，同一图片不能同时以行内和块级输出。
    fn extras(&mut self, out: &mut String, blocks: Vec<Value>, image: bool) {
        for v in blocks {
            let typ = v["type"].as_str().unwrap_or_default();
            if self.collect && matches!(typ, "image" | "chart" | "equation") {
                self.visuals.push(v);
                continue;
            }
            if image && typ == "image" {
                continue;
            }
            if matches!(typ, "chart" | "table")
                && let Some(s) = v["content"].as_str().filter(|s| !s.is_empty())
            {
                out.push_str(s)
            } else if let Some(uri) = v["image_base64"].as_str() {
                let _ = write!(out, r#"<img src="{}"/>"#, escape_html(uri, true));
            }
        }
    }
    /// 在单元格中先排正文和注释，再附加可独立读取的表格及其他块。
    fn cell_paragraph(&mut self, n: Node<'_, '_>, out: &mut String, wrap: bool) -> Result<()> {
        let items = self.atoms(n)?;
        if wrap {
            out.push_str("<p>")
        }
        for item in &items {
            item.html(out, wrap && self.collect)
        }
        if wrap {
            out.push_str("</p>")
        }
        for item in items {
            match item {
                Atom::Note(text) => self.notes.push(text),
                Atom::Blocks(blocks, img) if wrap => self.extras(out, blocks, img && !self.collect),
                _ => (),
            }
        }
        Ok(())
    }
    /// 标题项的每个段落是独立列表项；显式无标记列表展开为普通段落。
    fn cell_list(
        &mut self,
        n: Node<'_, '_>,
        depth: usize,
        inherited: &str,
        out: &mut String,
    ) -> Result<()> {
        let style = n
            .attribute((TEXT, "style-name"))
            .filter(|s| !s.is_empty())
            .unwrap_or(inherited);
        let level = self.styles.level(style, depth);
        let tag = if level.is_some_and(|s| s.ordered) {
            "ol"
        } else {
            "ul"
        };
        if let Some(l) = level {
            let _ = write!(out, "<{tag}");
            if l.ordered && l.start != 1 {
                let _ = write!(out, r#" start="{}""#, l.start);
            }
            out.push('>')
        }
        for item in n
            .children()
            .filter(|v| matches!(v.tag(), (TEXT, "list-item" | "list-header")))
        {
            let header = item.tag() == (TEXT, "list-header") && level.is_some();
            if level.is_some() && !header {
                out.push_str("<li>")
            }
            for c in item.children().filter(Node::is_element) {
                match c.tag() {
                    (TEXT, "p" | "h") => {
                        if header {
                            out.push_str("<li>")
                        }
                        self.cell_paragraph(c, out, level.is_none())?;
                        if header {
                            out.push_str("</li>")
                        }
                    }
                    (TEXT, "list") if !header => self.cell_list(c, depth + 1, style, out)?,
                    _ => (),
                }
            }
            if level.is_some() && !header {
                out.push_str("</li>")
            }
        }
        if level.is_some() {
            let _ = write!(out, "</{tag}>");
        }
        Ok(())
    }
    /// 每个模板只执行一次富文本、列表、嵌套表和对象读取。
    pub fn cell_html(&mut self, n: Node<'_, '_>) -> Result<String> {
        let mut out = String::new();
        for c in n.children().filter(Node::is_element) {
            match c.tag() {
                (TEXT, "p" | "h") => self.cell_paragraph(c, &mut out, true)?,
                (TEXT, "list") => self.cell_list(c, 0, "", &mut out)?,
                (TABLE, "table") => {
                    if let Some(t) = Grid::read(self, c)?.html() {
                        out.push_str(&t)
                    }
                }
                (DRAW, "frame") => {
                    let (atom, blocks) = self.frame(c)?;
                    if let Some(a) = &atom {
                        a.html(&mut out, self.collect)
                    }
                    self.extras(
                        &mut out,
                        blocks,
                        matches!(atom, Some(Atom::Image(..))) && !self.collect,
                    )
                }
                _ => (),
            }
        }
        Ok(out)
    }
}
