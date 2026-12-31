//! Word 行边界使用各行实际坐标，跨行合并时只匹配相同的列区间。
use super::*;
use convert::Element;
use docvortex_common::assets::escape_html;
use std::fmt::Write;
enum Part<'a> {
    Text(&'a Paragraph),
    Table(String),
}
type Parts<'a> = Vec<Part<'a>>;
struct Row<'a> {
    cells: Vec<Parts<'a>>,
    format: Option<&'a sprm::TableFormat>,
    edges: Vec<i32>,
}
impl<'a> Row<'a> {
    /// 只有边界数足够时使用 TTP 中的列坐标，否则按自然顺序布置。
    fn new(cells: Vec<Parts<'a>>, format: Option<&'a sprm::TableFormat>) -> Self {
        let edges = format
            .and_then(|s| s.boundaries.get(..=cells.len()))
            .map_or_else(|| (0..=cells.len() as i32).collect(), |v| v.to_vec());
        Self {
            cells,
            format,
            edges,
        }
    }
}
#[derive(Default)]
struct Cell<'a> {
    blocks: Parts<'a>,
    rows: usize,
    cols: usize,
}
/// 关闭指定层数以外的列表，避免列表跨过嵌套表或普通段落。
fn close(stack: &mut Vec<&str>, out: &mut String, level: usize) {
    while stack.len() > level {
        let _ = write!(out, "</{}>", stack.pop().unwrap());
    }
}
impl Cell<'_> {
    /// 按单元格内段落的实际顺序拼接列表、文字、图像与嵌套表。
    fn html(self, out: &mut String, tag: &str) {
        let _ = write!(out, "<{tag}");
        if self.rows > 1 {
            let _ = write!(out, r#" rowspan="{}""#, self.rows);
        }
        if self.cols > 1 {
            let _ = write!(out, r#" colspan="{}""#, self.cols);
        }
        out.push('>');
        let mut stack = vec![];
        for b in self.blocks {
            match b {
                Part::Table(t) => {
                    close(&mut stack, out, 0);
                    out.push_str(&t)
                }
                Part::Text(p) => {
                    if let Some(info) = &p.list {
                        let tag = if info.start.is_some() { "ol" } else { "ul" };
                        close(&mut stack, out, info.level + 1);
                        if stack.len() == info.level + 1 && stack.last() != Some(&tag) {
                            close(&mut stack, out, info.level)
                        }
                        while stack.len() <= info.level {
                            let _ = write!(out, "<{tag}>");
                            stack.push(tag)
                        }
                        out.push_str("<li>");
                        if !info.label.is_empty() {
                            out.push_str(&escape_html(&info.label, true));
                            out.push(' ')
                        }
                        out.push_str(&Run::html(&p.runs, true))
                    } else {
                        close(&mut stack, out, 0);
                        let html = Run::html(&p.runs, false);
                        if !html.is_empty() {
                            out.push_str("<p>");
                            out.push_str(&html);
                            out.push_str("</p>")
                        }
                    }
                    for image in &p.images {
                        image.html(out)
                    }
                    if p.list.is_some() {
                        out.push_str("</li>")
                    }
                }
            }
        }
        close(&mut stack, out, 0);
        let _ = write!(out, "</{tag}>");
    }
}
/// 同一行横向合并保留文字，纵向续格只增加起点高度，不重复输出。
fn html(rows: Vec<Row<'_>>, b: &mut Budget) -> Result<String> {
    let mut edges = rows
        .iter()
        .flat_map(|r| &r.edges)
        .copied()
        .collect::<Vec<_>>();
    edges.sort_unstable();
    edges.dedup();
    let col = |n| edges.binary_search(&n).unwrap();
    let mut origins = HashMap::<(usize, usize), usize>::new();
    let mut all = Vec::<Cell>::new();
    let mut layout = vec![];
    for row in rows {
        let start = all.len();
        let leading = col(row.edges[0]);
        let trailing = edges.len() - 1 - col(*row.edges.last().unwrap());
        let formats = row.format.filter(|s| s.boundaries.len() > row.cells.len());
        let mut gap = |n| {
            if n > 0 {
                all.push(Cell {
                    cols: n,
                    ..Default::default()
                })
            }
        };
        gap(leading);
        let first = all.len();
        for (i, parts) in row.cells.into_iter().enumerate() {
            let fmt = formats
                .and_then(|f| f.cells.get(i))
                .copied()
                .unwrap_or_default();
            let pair = (col(row.edges[i]), col(row.edges[i + 1]));
            let cols = pair.1.saturating_sub(pair.0).max(1);
            if fmt.h == 1 && all.len() > first {
                let prev = all.last_mut().unwrap();
                prev.cols += cols;
                prev.blocks.extend(parts);
                continue;
            }
            if fmt.v == 1
                && let Some(&origin) = origins.get(&pair)
            {
                all[origin].rows += 1;
            } else {
                if fmt.v == 3 {
                    origins.insert(pair, all.len());
                }
                all.push(Cell {
                    blocks: parts,
                    cols,
                    rows: 1,
                })
            }
            b.charge(cols)?
        }
        b.charge(leading + trailing)?;
        if trailing > 0 {
            all.push(Cell {
                cols: trailing,
                ..Default::default()
            })
        }
        layout.push((row.format.is_some_and(|s| s.header), all.len() - start))
    }
    let mut out = String::from("<table>");
    let mut cells = all.into_iter();
    for (header, n) in layout {
        out.push_str("<tr>");
        for cell in cells.by_ref().take(n) {
            cell.html(&mut out, if header { "th" } else { "td" })
        }
        out.push_str("</tr>")
    }
    out.push_str("</table>");
    Ok(out)
}
/// 嵌套表一次消费一个真实层级。畸形深度不可使调用栈无界增长。
fn table(
    items: &[Paragraph],
    at: &mut usize,
    depth: usize,
    nested: usize,
    b: &mut Budget,
) -> Result<Option<String>> {
    if nested > 128 {
        return Err(over("DOC table nesting exceeds 128"));
    }
    let mut rows = vec![];
    let mut cells = vec![];
    let mut parts = vec![];
    while let Some(p) = items.get(*at).filter(|p| p.depth >= depth) {
        if p.depth > depth {
            parts.push(Part::Table(
                table(items, at, p.depth, nested + 1, b)?
                    .unwrap_or_else(|| "<table></table>".into()),
            ));
            continue;
        }
        if p.visible() || !p.cell && !p.row {
            parts.push(Part::Text(p))
        }
        if p.row {
            if !parts.is_empty() {
                cells.push(std::mem::take(&mut parts))
            }
            if !cells.is_empty() {
                rows.push(Row::new(std::mem::take(&mut cells), p.format.as_ref()))
            }
        } else if p.cell {
            cells.push(std::mem::take(&mut parts))
        }
        *at += 1
    }
    if !parts.is_empty() {
        cells.push(parts)
    }
    if !cells.is_empty() {
        rows.push(Row::new(cells, None))
    }
    if rows.is_empty() {
        Ok(None)
    } else {
        html(rows, b).map(Some)
    }
}
/// 只把主故事的连续表格段落归组，其余段落保持原 CP。
pub fn elements<'a>(items: &'a [Paragraph], b: &mut Budget) -> Result<Vec<(usize, Element<'a>)>> {
    let mut at = 0;
    let mut out = vec![];
    while let Some(p) = items.get(at) {
        if p.depth > 0 {
            if let Some(t) = table(items, &mut at, 1, 0, b)? {
                out.push((p.start, Element::Table(t)))
            }
        } else {
            out.push((p.start, Element::Paragraph(p)));
            at += 1
        }
    }
    Ok(out)
}
