//! 稀疏表格扫描。跨行和跨列按区间维护，不按跨度分配二维数组。
use crate::markup::{Markup, NodeId};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub type Occupied = BTreeMap<usize, BTreeSet<usize>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct RowMetrics {
    pub row_idx: usize,
    pub effective_cols: usize,
    pub actual_cols: usize,
    pub visual_cols: usize,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Default)]
pub struct RenderedCellSegment {
    pub text: String,
    pub start_col: usize,
    pub end_col: usize,
    pub has_non_text_content: bool,
    pub start_row: Option<usize>,
    pub end_row: Option<usize>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Cell {
    pub node: Option<NodeId>,
    pub row: usize,
    pub until: usize,
    pub start: usize,
    pub end: usize,
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Slot {
    pub start: usize,
    pub end: usize,
    pub owner: Cell,
}
#[derive(Clone, Debug, Default)]
pub(super) struct Grid {
    pub rows: Vec<Vec<Cell>>,
    pub segments: Vec<Vec<Slot>>,
    pub metrics: Vec<RowMetrics>,
    pub total: usize,
    pub last: Option<usize>,
    pub tail: Vec<Cell>,
}

/// 从 HTML 属性取得有效跨度。结构统计允许零，写出合并表时再严格校验。
pub(super) fn span(doc: &Markup, cell: NodeId, key: &str) -> Option<usize> {
    doc[cell].attr(key).unwrap_or("1").trim().parse().ok()
}
/// 空白占位也可能包含公式或图片，不能据空文字删除。
pub(super) fn has_media(doc: &Markup, id: NodeId) -> bool {
    doc.descendants(id).any(|n| {
        matches!(
            doc[n].name.as_str(),
            "img" | "svg" | "math" | "eq" | "table" | "figure" | "object" | "embed" | "canvas"
        )
    })
}
/// 在当前可见行写入覆盖区间，普通统计保留最后写入者，严格模式拒绝重叠。
fn overlay(slots: &mut BTreeMap<usize, Slot>, cell: Cell, strict: bool) -> Option<()> {
    if cell.end <= cell.start {
        return (!strict).then_some(());
    }
    let mut cursor = slots
        .range(..=cell.start)
        .next_back()
        .filter(|(_, v)| v.end > cell.start)
        .map(|(&start, _)| start)
        .unwrap_or(cell.start);
    while let Some((&k, &v)) = slots.range(cursor..cell.end).next() {
        if strict {
            return None;
        }
        slots.remove(&k);
        if k < cell.start {
            slots.insert(
                k,
                Slot {
                    end: cell.start,
                    ..v
                },
            );
        }
        if v.end > cell.end {
            slots.insert(
                cell.end,
                Slot {
                    start: cell.end,
                    ..v
                },
            );
        }
        cursor = cell.start;
    }
    slots.insert(
        cell.start,
        Slot {
            start: cell.start,
            end: cell.end,
            owner: cell,
        },
    );
    Some(())
}
/// 扫描当前行及继承的区间，严格模式还验证每行完整覆盖给定逻辑列。
pub(super) fn scan(
    doc: &Markup,
    rows: &[NodeId],
    initial: Option<&Occupied>,
    strict_width: Option<usize>,
) -> Option<Grid> {
    let strict = strict_width.is_some();
    if rows.is_empty() || strict_width == Some(0) {
        return None;
    }
    let mut grid = Grid::default();
    let mut active: Vec<Cell> = vec![];
    for (r, &row) in rows.iter().enumerate() {
        let mut slots = BTreeMap::new();
        let mut cells = vec![];
        let mut col = 0;
        let mut actual = 0usize;
        if let Some(cols) = initial.and_then(|v| v.get(&r)) {
            for &i in cols {
                overlay(
                    &mut slots,
                    Cell {
                        node: None,
                        start: i,
                        end: i.checked_add(1)?,
                        row: r,
                        until: r + 1,
                    },
                    false,
                )?
            }
        }
        active.retain(|v| v.until > r);
        for &cell in &active {
            overlay(&mut slots, cell, strict)?
        }
        for node in doc
            .descendants(row)
            .filter(|&n| matches!(doc[n].name.as_str(), "th" | "td"))
        {
            if strict && (doc[node].parent != Some(row) || doc.find(node, "table").is_some()) {
                return None;
            }
            while let Some((_, v)) = slots.range(..=col).next_back().filter(|(_, v)| v.end > col) {
                col = v.end
            }
            let w = span(doc, node, "colspan")?;
            let h = span(doc, node, "rowspan")?;
            let end = col.checked_add(w)?;
            if let Some(width) = strict_width
                && (h == 0 || w == 0 || end > width)
            {
                return None;
            }
            let cell = Cell {
                node: Some(node),
                row: r,
                until: r.checked_add(h)?,
                start: col,
                end,
            };
            if h > 0 {
                overlay(&mut slots, cell, strict)?
            }
            if h > 1 {
                active.push(cell)
            }
            cells.push(cell);
            actual = actual.checked_add(w)?;
            col = end;
        }
        let width = slots.last_key_value().map_or(0, |(_, v)| v.end);
        if let Some(expected) = strict_width
            && (width != expected
                || slots.values().map(|s| s.end - s.start).sum::<usize>() != expected)
        {
            return None;
        }
        if !cells.is_empty() {
            grid.last = Some(r)
        }
        grid.total = grid.total.max(col).max(width);
        grid.metrics.push(RowMetrics {
            row_idx: r,
            effective_cols: width,
            actual_cols: actual,
            visual_cols: cells.len(),
        });
        grid.rows.push(cells);
        grid.segments.push(slots.into_values().collect());
    }
    grid.tail = active
        .into_iter()
        .filter(|v| v.until > rows.len())
        .collect();
    Some(grid)
}

/// 负数从最后一行反向索引，超界时无可见片段。
pub(super) fn resolve_row(len: usize, row: isize) -> Option<usize> {
    let i = if row < 0 {
        len.checked_add_signed(row)?
    } else {
        row as usize
    };
    (i < len).then_some(i)
}
