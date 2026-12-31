//! RTF 表格 HTML。按行边界换算逻辑列，合并续格不覆盖有实际正文的单元格。
use super::*;
use convert::{Converter, Image};
use docvortex_common::assets::escape_html;
use std::fmt::Write;
use table::Merge;
struct Origin<'a> {
    row: usize,
    col: usize,
    h: usize,
    w: usize,
    blocks: &'a [Block],
}
impl Converter {
    /// 表内超链接、换行、公式与图片使用固定的行内标签。
    fn inline(&mut self, out: &mut String, p: &Paragraph) {
        for v in &p.parts {
            match v {
                Inline::Text(s, style, url) => out.push_str(
                    &self
                        .segment(s, *style, url.as_deref())
                        .html()
                        .replace('\n', "<br>"),
                ),
                Inline::Equation(tex) => {
                    let _ = write!(out, "<eq>{}</eq>", escape_html(tex, false));
                }
                Inline::Break => out.push_str("<br>"),
                Inline::Note(i) => {
                    let _ = write!(out, "<sup>[{}]</sup>", self.numbers[i]);
                }
                Inline::Image(pic) => match self.image(pic) {
                    Some(Image::Uri(uri)) => {
                        let _ = write!(out, r#"<img src="{}" alt="">"#, escape_html(&uri, true));
                    }
                    Some(Image::Equation(tex)) => {
                        let _ = write!(out, "<eq>{}</eq>", escape_html(&tex, false));
                    }
                    None => (),
                },
                Inline::Anchor(_) => (),
            }
        }
    }
    /// 子级不能跳过不存在的父级，每层容器采用第一个项目的起始值。
    fn list(&mut self, out: &mut String, run: &[&Paragraph], level: usize) {
        let first = run[0].list.as_ref().unwrap();
        if first.ordered {
            let _ = write!(out, r#"<ol start="{}">"#, first.start);
        } else {
            out.push_str("<ul>")
        }
        let mut i = 0;
        while i < run.len() {
            out.push_str("<li>");
            self.inline(out, run[i]);
            i += 1;
            let start = i;
            while i < run.len() && run[i].list.as_ref().unwrap().level > level {
                i += 1
            }
            if i > start {
                self.list(out, &run[start..i], level + 1)
            }
            out.push_str("</li>")
        }
        out.push_str(if first.ordered { "</ol>" } else { "</ul>" });
    }
    /// 表内项目按连续的列表标识聚合，其余段落按代码、引用与普通文字分别呈现。
    fn blocks_html(&mut self, out: &mut String, blocks: &[Block]) -> Result<()> {
        let mut i = 0;
        while let Some(block) = blocks.get(i) {
            match block {
                Block::Paragraph(p) if p.list.is_some() => {
                    let id = p.list.as_ref().unwrap().id;
                    let mut run = vec![];
                    while let Some(Block::Paragraph(p)) = blocks.get(i)
                        && p.list.as_ref().is_some_and(|v| v.id == id)
                    {
                        run.push(p);
                        i += 1
                    }
                    self.list(out, &run, 0);
                    continue;
                }
                Block::Paragraph(p) if p.style == BlockStyle::Code => {
                    let _ = write!(
                        out,
                        "<pre><code>{}</code></pre>",
                        escape_html(&self.plain(&p.parts), true)
                    );
                }
                Block::Paragraph(p) => {
                    let tag = if p.style == BlockStyle::Quote {
                        "blockquote"
                    } else {
                        "p"
                    };
                    let _ = write!(out, "<{tag}>");
                    self.inline(out, p);
                    let _ = write!(out, "</{tag}>");
                }
                Block::Equation(tex) => {
                    let _ = write!(out, "<p><eq>{}</eq></p>", escape_html(tex, false));
                }
                Block::Table(rows) => out.push_str(&self.table(rows)?),
            }
            i += 1
        }
        Ok(())
    }
    /// 只保留前一行的列索引，已落位的合并起点在整表扫描后统一输出。
    pub fn table(&mut self, rows: &[Row]) -> Result<String> {
        let mut edges = rows
            .iter()
            .flat_map(|r| r.cells.iter().filter_map(|c| c.def.edge))
            .collect::<Vec<_>>();
        edges.sort_unstable();
        edges.dedup();
        let width = if edges.is_empty() {
            rows.iter().map(|r| r.cells.len()).max().unwrap_or_default()
        } else {
            edges.len()
        };
        if width.saturating_mul(rows.len()) > MAX_GRID_SLOTS {
            return Err(over(format!(
                "RTF table exceeds max_grid_slots={MAX_GRID_SLOTS}"
            )));
        }
        let mut origins = Vec::<Origin>::new();
        let mut prev = vec![None::<usize>; width];
        for (row, r) in rows.iter().enumerate() {
            let mut slots = vec![None::<usize>; width];
            let mut col = 0;
            for (i, cell) in r.cells.iter().enumerate() {
                if col >= width {
                    break;
                }
                let end = cell
                    .def
                    .edge
                    .and_then(|n| edges.binary_search(&n).ok())
                    .unwrap_or(i)
                    .clamp(col, width - 1);
                let empty = self.plain_blocks(&cell.blocks).trim().is_empty();
                let id = if cell.def.v == Merge::Continue
                    && empty
                    && let Some(id) = prev[col]
                {
                    let origin = &mut origins[id];
                    origin.h = origin.h.max(row + 1 - origin.row);
                    id
                } else if cell.def.h == Merge::Continue
                    && empty
                    && col > 0
                    && let Some(id) = slots[col - 1]
                {
                    let origin = &mut origins[id];
                    origin.w = origin.w.max(end + 1 - origin.col);
                    id
                } else {
                    let id = origins.len();
                    origins.push(Origin {
                        row,
                        col,
                        h: 1,
                        w: end + 1 - col,
                        blocks: &cell.blocks,
                    });
                    id
                };
                slots[col..=end].fill(Some(id));
                col = end + 1;
            }
            for (col, slot) in slots.iter_mut().enumerate().skip(col) {
                *slot = Some(origins.len());
                origins.push(Origin {
                    row,
                    col,
                    h: 1,
                    w: 1,
                    blocks: &[],
                })
            }
            prev = slots;
        }
        let mut out = String::from("<table>");
        let mut iter = origins.into_iter().peekable();
        for (row, r) in rows.iter().enumerate() {
            let tag = if r.header { "th" } else { "td" };
            out.push_str("<tr>");
            while let Some(o) = iter.next_if(|o| o.row == row) {
                let _ = write!(out, "<{tag}");
                if o.h > 1 {
                    let _ = write!(out, r#" rowspan="{}""#, o.h);
                }
                if o.w > 1 {
                    let _ = write!(out, r#" colspan="{}""#, o.w);
                }
                out.push('>');
                self.blocks_html(&mut out, o.blocks)?;
                let _ = write!(out, "</{tag}>");
            }
            out.push_str("</tr>")
        }
        out.push_str("</table>");
        Ok(out)
    }
}
