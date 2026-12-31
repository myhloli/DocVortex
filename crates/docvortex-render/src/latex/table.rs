//! HTML 网格到 longtable 和嵌套 tabular；跨行下边界仅在实际终止列绘制。
use super::{
    Renderer, assets,
    inline::{escape, escape_url},
};
use crate::{
    cell::{Part, parts},
    grid::{Cell, Grid, Layout, MAX_NESTED_TABLE_DEPTH, parse_tables},
};
use docvortex_common::markup::{Markup, NodeId, ROOT};
use std::fmt::Write;

/// 按列数分配单元格宽度，预留栏间距和边框。
fn width(span: usize, cols: usize) -> String {
    format!("{:.6}\\linewidth", 0.94 * span as f64 / cols as f64)
}
/// 将所有连续的结束列合并为一条横线，不切断跨行内容。
fn rules(out: &mut String, row: &[&Cell], idx: usize) {
    if row.iter().all(|c| c.end_row() == idx) {
        out.push_str("\n\\hline");
        return;
    }
    let mut start = None;
    for c in row {
        if c.end_row() == idx {
            start.get_or_insert(c.column + 1);
        } else if let Some(left) = start.take() {
            write!(out, "\n\\cline{{{left}-{}}}", c.column).unwrap();
        }
    }
    if let Some(left) = start {
        write!(
            out,
            "\n\\cline{{{left}-{}}}",
            row.last().unwrap().end_column() + 1
        )
        .unwrap();
    }
}
impl Renderer {
    /// 顶层长表可以分栏分段，嵌套表格只在单元格内布局。
    pub(super) fn table(&self, html: &str) -> Result<String, String> {
        self.table_source(&Markup::parse_explicit(html), ROOT, 1)
    }
    /// 只在顶层压缩宽表列距，子表的相对宽度保持独立。
    fn table_source(&self, tree: &Markup, root: NodeId, depth: usize) -> Result<String, String> {
        if depth > MAX_NESTED_TABLE_DEPTH {
            return Err(format!(
                "Nested table depth exceeds {MAX_NESTED_TABLE_DEPTH}"
            ));
        }
        let grids = parse_tables(
            tree,
            root,
            if depth == 1 {
                Layout::Reflow
            } else {
                Layout::Strict
            },
        )?;
        let mut parts = vec![];
        let mut columns = 0;
        for grid in &grids {
            columns = columns.max(grid.column_count);
            parts.push(self.table_grid(tree, grid, depth)?)
        }
        let content = parts.join("\n\n");
        if depth == 1 && columns > 2 {
            Ok(format!(
                "\\begingroup\n\\setlength{{\\tabcolsep}}{{{:.6}\\linewidth}}\n{content}\n\\endgroup",
                0.02 / columns as f64
            ))
        } else {
            Ok(content)
        }
    }
    /// 同一合并单元格只在起始行渲染，后续行使用空的跨列占位。
    fn table_grid(&self, tree: &Markup, grid: &Grid, depth: usize) -> Result<String, String> {
        let env = if depth == 1 { "longtable" } else { "tabular" };
        let column = format!(
            r">{{\raggedright\arraybackslash}}p{{{}}}|",
            width(1, grid.column_count)
        );
        let mut out = format!(
            "\\begin{{{env}}}{{|{}}}\n\\hline",
            column.repeat(grid.column_count)
        );
        for (idx, row) in grid.rows().iter().enumerate() {
            out.push('\n');
            for (n, c) in row.iter().enumerate() {
                if n > 0 {
                    out.push_str(" & ")
                }
                if c.row == idx {
                    out.push_str(&self.table_cell(tree, c, grid.column_count, depth)?)
                } else if c.colspan > 1 {
                    write!(out, r"\multicolumn{{{}}}{{|l|}}{{}}", c.colspan).unwrap()
                }
            }
            out.push_str(r" \\");
            rules(&mut out, row, idx);
        }
        write!(out, "\n\\end{{{env}}}").unwrap();
        Ok(out)
    }
    /// 保留文字、链接、图片和内部表的交错顺序，再应用表头和合并样式。
    fn table_cell(
        &self,
        tree: &Markup,
        c: &Cell,
        columns: usize,
        depth: usize,
    ) -> Result<String, String> {
        let mut segments = vec![];
        for part in parts(tree, c.tag, true)? {
            let text = match part {
                Part::Text(spans) => self.anchors.spans(&spans),
                Part::Visual(id) if tree[id].name == "table" => {
                    self.table_source(tree, id, depth + 1)?
                }
                Part::Visual(id) => self.cell_image(
                    tree[id].attr("src").unwrap_or(""),
                    tree[id].attr("alt").unwrap_or("image"),
                ),
            };
            if !text.is_empty() {
                segments.push(text)
            }
        }
        let mut content = if segments.is_empty() {
            "~".into()
        } else {
            segments.join(r"\par ")
        };
        if c.is_header {
            content = format!(r"\cellcolor{{DocVortexTableHeader}}\textbf{{{content}}}")
        }
        let w = width(c.colspan, columns);
        if c.rowspan > 1 {
            content = format!(
                r"\multirow{{{}}}{{*}}{{\parbox[t]{{{w}}}{{{content}}}}}",
                c.rowspan
            )
        }
        if c.colspan > 1 {
            content = format!(r"\multicolumn{{{}}}{{|p{{{w}}}|}}{{{content}}}", c.colspan)
        }
        Ok(content)
    }
    /// 表格内远程图片只提供可访问链接，损坏或缺失路径使用斜体说明。
    fn cell_image(&self, src: &str, alt: &str) -> String {
        if let Some(path) = assets::html_path(src, &self.base) {
            return format!(
                r"\includegraphics[width=.85\linewidth,height=.25\textheight,keepaspectratio]{{\detokenize{{{path}}}}}"
            );
        }
        let label = format!(r"\textit{{image unavailable: {}}}", escape(alt, true));
        let src = src.trim();
        if src.starts_with("http://") || src.starts_with("https://") {
            format!(r"\href{{{}}}{{{label}}}", escape_url(src))
        } else {
            label
        }
    }
}
