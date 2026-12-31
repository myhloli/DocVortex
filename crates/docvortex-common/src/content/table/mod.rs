//! 表格结构、视觉区间、续表关系及展示时的无副作用合并。
mod grid;
pub mod rules;
use crate::{
    content::text::full_to_half,
    markup::{Markup, NodeId, ROOT},
    unicode::is_space,
};
use docvortex_schema::BBox;
use grid::*;
pub use grid::{Occupied, RenderedCellSegment, RowMetrics};

pub const MAX_HEADER_ROWS: usize = 5;

#[derive(Debug, Clone)]
struct Signature {
    spans: Vec<(usize, usize)>,
    display: Vec<String>,
    texts: Vec<String>,
}
#[derive(Debug, Clone)]
pub struct TableMergeState {
    pub total_cols: usize,
    pub row_effective_cols: Vec<usize>,
    pub last_data_row_metrics: RowMetrics,
    pub rows: Vec<NodeId>,
    pub doc: Markup,
    tbody: NodeId,
    grid: Grid,
    headers: Vec<Signature>,
    header_limit: usize,
}

impl TableMergeState {
    /// 按原始行顺序提供表头签名和首批数据行，供需要可编辑 DOM 的宿主恢复公共类型。
    pub fn front_cache(&self) -> serde_json::Value {
        let headers: Vec<_> = self
            .headers
            .iter()
            .enumerate()
            .map(|(index, h)| {
                let (widths, heights): (Vec<_>, Vec<_>) = h.spans.iter().copied().unzip();
                serde_json::json!([
                    self.row_effective_cols[index],
                    widths,
                    heights,
                    h.texts,
                    h.display
                ])
            })
            .collect();
        let count = self
            .header_limit
            .saturating_add(1)
            .min(self.grid.metrics.len());
        serde_json::json!([headers, self.grid.metrics[..count]])
    }
    /// 将跨末行的单元格以半开区间传递，避免根据未验证的跨度分配任意大小的集合。
    pub fn tail_ranges(&self) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
        self.grid
            .tail
            .iter()
            .map(|cell| (cell.until - self.rows.len(), cell.start, cell.end))
    }
}

/// 单元格文本保留内部空格，规范全角英数和符号。
fn display(doc: &Markup, n: NodeId) -> String {
    full_to_half(doc.text(n, "", false).trim_matches(is_space))
}
/// 解析独立 HTML 表格并构建可复用的行布局与表头摘要。
pub fn build_table_state_from_html(html: &str, max_header_rows: usize) -> Option<TableMergeState> {
    if html.is_empty() {
        return None;
    }
    let doc = Markup::parse_fragment(html);
    let tbody = doc
        .find(ROOT, "tbody")
        .or_else(|| doc.find(ROOT, "table"))?;
    let rows = doc
        .descendants(ROOT)
        .filter(|&i| doc[i].name == "tr")
        .collect::<Vec<_>>();
    let grid = scan(&doc, &rows, None, None)?;
    if grid.total == 0 {
        return None;
    }
    let last_data_row_metrics = grid.metrics[grid.last?];
    let headers = grid
        .rows
        .iter()
        .take(max_header_rows)
        .map(|cells| {
            let display = cells
                .iter()
                .map(|c| display(&doc, c.node.unwrap()))
                .collect::<Vec<_>>();
            let texts = display
                .iter()
                .map(|s| s.chars().filter(|&c| !is_space(c)).collect())
                .collect();
            Signature {
                spans: cells
                    .iter()
                    .map(|v| (v.end - v.start, v.until - v.row))
                    .collect(),
                display,
                texts,
            }
        })
        .collect();
    Some(TableMergeState {
        total_cols: grid.total,
        row_effective_cols: grid.metrics.iter().map(|m| m.effective_cols).collect(),
        last_data_row_metrics,
        rows,
        doc,
        tbody,
        grid,
        headers,
        header_limit: max_header_rows,
    })
}
/// 读取指定行所有视觉连续区间，外来占位不虚构起始行。
pub fn build_row_rendered_cell_segments(
    state: &TableMergeState,
    row: isize,
    initial: Option<&Occupied>,
) -> Vec<RenderedCellSegment> {
    let Some(i) = resolve_row(state.rows.len(), row) else {
        return vec![];
    };
    let recalculated;
    let grid = if initial.is_some() {
        let Some(other) = scan(&state.doc, &state.rows[..=i], initial, None) else {
            return vec![];
        };
        recalculated = other;
        &recalculated
    } else {
        &state.grid
    };
    grid.segments[i]
        .iter()
        .map(|s| {
            let mut segment = RenderedCellSegment {
                start_col: s.start,
                end_col: s.end,
                ..Default::default()
            };
            if let Some(n) = s.owner.node {
                segment.start_row = Some(s.owner.row);
                segment.end_row = Some(s.owner.until);
                segment.text = display(&state.doc, n);
                segment.has_non_text_content = has_media(&state.doc, n);
            }
            segment
        })
        .collect()
}
/// 只计可见单元格区间，包含由上方行延续的片段。
pub fn calculate_row_rendered_segments(state: &TableMergeState, row: isize) -> usize {
    resolve_row(state.rows.len(), row).map_or(0, |i| state.grid.segments[i].len())
}
/// 先比较严格文字和跨度，再在没有任何匹配时按视觉区间作第二轮判断。
pub fn detect_table_headers(
    a: &TableMergeState,
    b: &TableMergeState,
    limit: usize,
) -> (usize, bool, Vec<Vec<String>>) {
    for strict in [true, false] {
        let mut matched = vec![];
        for (i, (left, right)) in a.headers.iter().zip(&b.headers).take(limit).enumerate() {
            let compatible = if strict {
                left.spans == right.spans && a.row_effective_cols[i] == b.row_effective_cols[i]
            } else {
                a.grid.segments[i].len() == b.grid.segments[i].len()
            };
            if !compatible || left.texts != right.texts {
                break;
            }
            matched.push(left.display.clone());
        }
        if !matched.is_empty() {
            return (matched.len(), true, matched);
        }
    }
    (0, false, vec![])
}
/// 将表头范围扩展至最后一个关联跨行单元格末端。
pub fn expand_header_count_by_rowspan(state: &TableMergeState, count: isize) -> isize {
    if count <= 0 {
        return count;
    }
    let mut end = (count as usize).min(state.rows.len());
    let mut i = 0;
    while i < end {
        for c in &state.grid.rows[i] {
            end = end.max(c.until.min(state.rows.len()))
        }
        i += 1;
    }
    end as isize
}
/// 获取排除重复表头和跨行覆盖区段后的首个数据行。
fn data_start(previous: &TableMergeState, current: &TableMergeState) -> usize {
    let (n, _, _) = detect_table_headers(previous, current, MAX_HEADER_ROWS);
    expand_header_count_by_rowspan(current, n as isize) as usize
}
/// 把文档单位框转换成严格的千分位矩形，防止异常宽度成为续表证据。
fn normalized(b: BBox) -> Option<[i32; 4]> {
    if b.iter().any(|v| !(0.0..=1.).contains(v)) {
        return None;
    }
    let r = b.map(|v| (v * 1000.).round_ties_even() as i32);
    (r[2] > r[0] && r[3] > r[1]).then_some(r)
}
/// 仅低于百分之十的宽度变化可用作表格延续依据。
fn widths(a: BBox, b: BBox) -> bool {
    let (Some(x), Some(y)) = (normalized(a), normalized(b)) else {
        return false;
    };
    let (w1, w2) = (x[2] - x[0], y[2] - y[0]);
    (w1 - w2).abs() * 10 < w1.min(w2)
}
/// 检查逻辑列、实际列或可见分段一致性，缺少任一框时只比较结构。
pub fn can_merge_by_structure(
    current: &TableMergeState,
    previous: &TableMergeState,
    current_bbox: Option<BBox>,
    previous_bbox: Option<BBox>,
) -> bool {
    if let (Some(a), Some(b)) = (current_bbox, previous_bbox)
        && !widths(a, b)
    {
        return false;
    }
    if current.total_cols == previous.total_cols {
        return true;
    }
    let row = data_start(previous, current);
    if row > current.header_limit {
        return false;
    }
    let Some(first) = current.grid.metrics.get(row) else {
        return false;
    };
    let last = &previous.last_data_row_metrics;
    last.effective_cols == first.effective_cols
        || last.actual_cols == first.actual_cols
        || previous.grid.segments[last.row_idx].len() == current.grid.segments[row].len()
}
mod document;
pub use document::merge_table;
mod mapping;
mod merge;
#[cfg(test)]
mod tests;
pub use mapping::ColumnMapping;
pub use merge::{merge_table_content, merge_table_content_with_columns};
