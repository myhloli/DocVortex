//! HTML 导出表格的逻辑坐标、合并关系和分页预算。用稀疏行区间判断占位，避免按不可信跨度分配矩阵。
use docvortex_common::{
    markup::{Markup, NodeId},
    unicode::{is_space, repr},
};
use std::collections::{BTreeMap, HashSet};
pub const MAX_NESTED_TABLE_DEPTH: usize = 4;
pub const MAX_TABLE_ROWS: usize = 500;
pub const MAX_TABLE_COLUMNS: usize = 100;
pub const MAX_TABLE_SLOTS: usize = 10_000;
pub const REFLOW_TABLE_COLUMNS: usize = 12;
const REFLOW_SLOTS: usize = MAX_TABLE_ROWS * MAX_TABLE_COLUMNS;
type GridResult<T> = std::result::Result<T, String>;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Layout {
    Strict,
    Reflow,
    Word,
}
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Cell {
    pub tag: NodeId,
    pub row: usize,
    pub column: usize,
    pub rowspan: usize,
    pub colspan: usize,
    pub is_header: bool,
}
impl Cell {
    /// 返回合并格最后一行的零基坐标。
    pub fn end_row(&self) -> usize {
        self.row + self.rowspan - 1
    }
    /// 返回合并格最后一列的零基坐标。
    pub fn end_column(&self) -> usize {
        self.column + self.colspan - 1
    }
}
#[derive(Debug, Clone)]
pub struct Grid {
    pub tag: NodeId,
    pub row_count: usize,
    pub column_count: usize,
    pub cells: Vec<Cell>,
    pub header_rows: Vec<usize>,
}
impl Grid {
    /// 按行列顺序列出覆盖每行的单元格，每个跨列格在一行中只出现一次。
    pub fn rows(&self) -> Vec<Vec<&Cell>> {
        let mut rows = vec![vec![]; self.row_count];
        for cell in &self.cells {
            for row in &mut rows[cell.row..=cell.end_row()] {
                row.push(cell)
            }
        }
        for row in &mut rows {
            row.sort_by_key(|c| c.column)
        }
        rows
    }
}
/// 只遍历当前层次的目标节点，遇到子表立即停止进入该子树。
fn local_tags(doc: &Markup, root: NodeId, name: &str) -> Vec<NodeId> {
    let mut stack = doc[root].children.iter().rev().copied().collect::<Vec<_>>();
    let mut out = vec![];
    while let Some(id) = stack.pop() {
        if doc[id].name == name {
            out.push(id)
        }
        if doc[id].name != "table" {
            stack.extend(doc[id].children.iter().rev().copied())
        }
    }
    out
}
/// 解析当前上下文的所有直接表格，嵌套表格由单元格渲染器按层级独立调用。
pub fn parse_tables(doc: &Markup, root: NodeId, layout: Layout) -> GridResult<Vec<Grid>> {
    let tags = if doc[root].name == "table" {
        vec![root]
    } else {
        local_tags(doc, root, "table")
    };
    if tags.is_empty() {
        return Err("HTML does not contain a top-level table".into());
    }
    let mut out = vec![];
    for tag in tags {
        let grid = parse(doc, tag, layout)?;
        if layout == Layout::Reflow {
            out.extend(split(grid)?)
        } else {
            out.push(grid)
        }
    }
    Ok(out)
}
/// 只接受正的 ASCII 十进制跨度。Word 的原有错误与重排格式分别保留。
fn span(doc: &Markup, id: NodeId, name: &str, layout: Layout) -> GridResult<usize> {
    let Some(raw) = doc[id].attr(name) else {
        return Ok(1);
    };
    let value = raw.trim_matches(is_space);
    if value.bytes().all(|c| c.is_ascii_digit())
        && let Ok(n) = value.parse::<usize>()
        && n > 0
        && (n <= MAX_TABLE_SLOTS || layout == Layout::Word)
    {
        return Ok(n);
    }
    Err(format!("Invalid {name}: {}", repr(raw)))
}
/// 用每行互不相交的半开区间检查坐标。单格和跨列格都只登记一次。
fn parse(doc: &Markup, tag: NodeId, layout: Layout) -> GridResult<Grid> {
    let rows = local_tags(doc, tag, "tr");
    let row_count = rows.len();
    let (max_rows, max_columns, max_slots) = match layout {
        Layout::Strict => (MAX_TABLE_ROWS, MAX_TABLE_COLUMNS, MAX_TABLE_SLOTS),
        Layout::Reflow => (REFLOW_SLOTS, REFLOW_SLOTS, REFLOW_SLOTS),
        Layout::Word => (usize::MAX, usize::MAX, usize::MAX),
    };
    if rows.is_empty() || row_count > max_rows {
        return Err(if layout == Layout::Word {
            "Table must contain at least one row".into()
        } else {
            format!("Table row count must be between 1 and {max_rows}")
        });
    }
    let mut lines = vec![BTreeMap::<usize, usize>::new(); row_count];
    let mut headers = vec![true; row_count];
    let mut cells = vec![];
    let mut slots = 0usize;
    let mut column_count = 0;
    for (row, &node) in rows.iter().enumerate() {
        let mut column = 0;
        for &id in &doc[node].children {
            let is_header = match doc[id].name.as_str() {
                "th" => true,
                "td" => false,
                _ => continue,
            };
            while let Some(&end) = lines[row].get(&column) {
                column = end
            }
            let rowspan = span(doc, id, "rowspan", layout)?;
            let colspan = span(doc, id, "colspan", layout)?;
            if rowspan > row_count - row {
                return Err(format!(
                    "rowspan exceeds table bounds at row={row}, column={column}"
                ));
            }
            if colspan > max_columns - column {
                return Err(format!("Table column count exceeds {max_columns}"));
            }
            if colspan > (max_slots - slots) / rowspan {
                return Err(format!("Table occupancy exceeds {max_slots} slots"));
            }
            let end = column + colspan;
            for i in row..row + rowspan {
                let line = &mut lines[i];
                let overlap = if line
                    .range(..column)
                    .next_back()
                    .is_some_and(|(_, x)| *x > column)
                {
                    Some(column)
                } else {
                    line.range(column..end).next().map(|(&x, _)| x)
                };
                if let Some(x) = overlap {
                    let prefix = if layout == Layout::Word {
                        "Cell span overlaps an occupied coordinate at"
                    } else {
                        "Cell span overlaps"
                    };
                    return Err(format!("{prefix} row={i}, column={x}"));
                }
                line.insert(column, end);
                headers[i] &= is_header;
            }
            cells.push(Cell {
                tag: id,
                row,
                column,
                rowspan,
                colspan,
                is_header,
            });
            column = end;
            slots += rowspan * colspan;
            column_count = column_count.max(column)
        }
    }
    if cells.is_empty() {
        return Err("Table must contain at least one cell".into());
    }
    let mut header_rows = vec![];
    for (row, line) in lines.iter().enumerate() {
        let mut column = 0;
        for (&start, &end) in line {
            if start != column {
                break;
            }
            column = end
        }
        if column != column_count {
            let prefix = if layout == Layout::Word {
                "Table occupancy must be rectangular; missing"
            } else {
                "Table occupancy is not rectangular at"
            };
            return Err(format!("{prefix} row={row}, column={column}"));
        }
        if headers[row]
            || doc
                .ancestors(rows[row])
                .take_while(|&p| p != tag)
                .any(|p| doc[p].name == "thead")
        {
            header_rows.push(row)
        }
    }
    Ok(Grid {
        tag,
        row_count,
        column_count,
        cells,
        header_rows,
    })
}
/// 优先向前寻找安全切点，当前整组都被占用时才向后扩展。
fn cuts(size: usize, limit: usize, blocked: &HashSet<usize>) -> Vec<usize> {
    let mut points = vec![0];
    let mut start = 0;
    while start + limit < size {
        let mut end = start + limit;
        while end > start && blocked.contains(&end) {
            end -= 1
        }
        if end == start {
            end += limit;
            while blocked.contains(&end) {
                end += 1
            }
        }
        points.push(end);
        start = end;
    }
    if start != size {
        points.push(size)
    }
    points
}
/// 先切列再切行，避免拆开任何跨行列关系，分片内重建相对坐标和表头。
fn split(grid: Grid) -> GridResult<Vec<Grid>> {
    if grid.column_count <= 2 * REFLOW_TABLE_COLUMNS
        && grid.row_count <= MAX_TABLE_ROWS
        && grid.row_count * grid.column_count <= MAX_TABLE_SLOTS
    {
        return Ok(vec![grid]);
    }
    let mut x = HashSet::new();
    let mut y = HashSet::new();
    for c in &grid.cells {
        x.extend(c.column + 1..=c.end_column());
        y.extend(c.row + 1..=c.end_row());
    }
    let xs = cuts(grid.column_count, REFLOW_TABLE_COLUMNS, &x);
    let widest = xs.windows(2).map(|w| w[1] - w[0]).max().unwrap();
    if widest > MAX_TABLE_COLUMNS {
        return Err("Cannot split merged columns within the table limit".into());
    }
    let height = MAX_TABLE_ROWS.min(MAX_TABLE_SLOTS / widest);
    let ys = cuts(grid.row_count, height, &y);
    if ys.windows(2).any(|w| w[1] - w[0] > height) {
        return Err("Cannot split merged rows within the table limit".into());
    }
    let mut groups = BTreeMap::<(usize, usize), Vec<Cell>>::new();
    for mut c in grid.cells {
        let i = xs.partition_point(|&p| p <= c.column) - 1;
        let j = ys.partition_point(|&p| p <= c.row) - 1;
        c.column -= xs[i];
        c.row -= ys[j];
        groups.entry((i, j)).or_default().push(c);
    }
    Ok(groups
        .into_iter()
        .map(|((i, j), cells)| {
            let start = grid.header_rows.partition_point(|&r| r < ys[j]);
            let end = grid.header_rows.partition_point(|&r| r < ys[j + 1]);
            Grid {
                tag: grid.tag,
                row_count: ys[j + 1] - ys[j],
                column_count: xs[i + 1] - xs[i],
                cells,
                header_rows: grid.header_rows[start..end]
                    .iter()
                    .map(|&r| r - ys[j])
                    .collect(),
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use docvortex_common::markup::ROOT;
    use serde_json::{Value, json};
    use std::{
        fs::{self, File},
        io::{BufRead, BufReader},
        path::PathBuf,
    };

    /// 合并表头不得在分页时被切成两个格子。重排不能丢失或重复原始格子。
    #[test]
    fn preserve_merged_groups() {
        let text = format!(
            "<table><tr><th rowspan='2'>ID</th>{}</tr><tr>{}</tr></table>",
            "<th colspan='4'>M</th>".repeat(12),
            "<td>N</td>".repeat(48)
        );
        let doc = Markup::parse_explicit(&text);
        let parts = parse_tables(&doc, ROOT, Layout::Reflow).unwrap();
        assert_eq!(parts.iter().map(|p| p.column_count).sum::<usize>(), 49);
        assert_eq!(parts.iter().map(|p| p.cells.len()).sum::<usize>(), 61);
        assert!(
            parts
                .iter()
                .all(|p| p.header_rows == [0] && p.rows().len() == 2 && p.column_count <= 12)
        )
    }
    /// 稀疏坐标布局不按 colspan 大小分配空间，超预算的固定纸宽表应直接失败。
    #[test]
    fn sparse_limits() {
        let doc = Markup::parse_explicit("<table><tr><td colspan='1000000000'>a</td></tr></table>");
        assert_eq!(
            parse_tables(&doc, ROOT, Layout::Word).unwrap()[0].column_count,
            1_000_000_000
        );
        assert_eq!(
            parse_tables(&doc, ROOT, Layout::Reflow).unwrap_err(),
            "Invalid colspan: '1000000000'"
        );
        let doc = Markup::parse_explicit("<table><tr><td colspan='101'>a</td></tr></table>");
        assert!(
            parse_tables(&doc, ROOT, Layout::Reflow)
                .unwrap_err()
                .starts_with("Cannot split")
        )
    }
    /// 在文档实际输入上重放三类排版约束，全部比对原始单元格和错误消息。
    #[test]
    #[ignore = "需先运行 dev/grid_reference.py"]
    fn original_grids() {
        let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../output/exports");
        let input = BufReader::new(File::open(out.join("grid.jsonl")).unwrap());
        let observed = BufReader::new(File::open(out.join("grid-observed.jsonl")).unwrap());
        let mut counts = [0usize; 3];
        let mut errors = [0usize; 3];
        let mut differences = vec![];
        for (i, line) in input.lines().chain(observed.lines()).enumerate() {
            let row: Value = serde_json::from_str(&line.unwrap()).unwrap();
            let doc = Markup::parse_explicit(row[1].as_str().unwrap());
            for (n, (name, layout)) in [
                ("strict", Layout::Strict),
                ("reflow", Layout::Reflow),
                ("word", Layout::Word),
            ]
            .into_iter()
            .enumerate()
            {
                let actual = match parse_tables(&doc, ROOT, layout) {
                    Err(reason) => {
                        errors[n] += 1;
                        Value::String(reason)
                    }
                    Ok(grids) => Value::Array(
                        grids
                            .iter()
                            .map(|g| {
                                let cells = g
                                    .cells
                                    .iter()
                                    .map(|c| {
                                        json!([
                                            c.row,
                                            c.column,
                                            c.rowspan,
                                            c.colspan,
                                            c.is_header,
                                            doc.text(c.tag, "", false)
                                        ])
                                    })
                                    .collect::<Vec<_>>();
                                json!([g.row_count, g.column_count, g.header_rows, cells])
                            })
                            .collect(),
                    ),
                };
                counts[n] += 1;
                if actual != row[2][name] {
                    differences.push(json!([
                        i,
                        &row[0],
                        name,
                        row[2][name].as_str(),
                        actual.as_str()
                    ]));
                    fs::write(
                        out.join(format!("grid-{i}-{name}.json")),
                        serde_json::to_vec(&actual).unwrap(),
                    )
                    .unwrap();
                }
            }
        }
        fs::write(
            out.join("grid-report.json"),
            serde_json::to_vec_pretty(
                &json!({"counts":counts,"errors":errors,"differences":differences}),
            )
            .unwrap(),
        )
        .unwrap();
        assert!(
            counts[0] >= 313 && differences.is_empty(),
            "{counts:?} {errors:?}, {} differences",
            differences.len()
        )
    }
}
