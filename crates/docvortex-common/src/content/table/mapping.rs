//! 表格接续只允许有源单元格边缘支撑的列映射，避免推测隐含细分列。
use super::{TableMergeState, grid::*};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnMapping {
    pub source_columns: usize,
    pub target_columns: usize,
    // 相同逻辑网格不需展开每个虚拟列。
    boundaries: Option<BTreeMap<usize, usize>>,
}
impl ColumnMapping {
    /// 记录无需调整的列布局，空间占用与列数无关。
    fn identity(columns: usize) -> Self {
        Self {
            source_columns: columns,
            target_columns: columns,
            boundaries: None,
        }
    }
    /// 在两张表的相邻数据行上建立单调、闭合的区间映射。
    fn boundary(source: &Grid, src_row: usize, target: &Grid, dst_row: usize) -> Option<Self> {
        let a = source.segments.get(src_row)?;
        let b = target.segments.get(dst_row)?;
        if a.is_empty() || a.len() != b.len() {
            return None;
        }
        let mut boundaries = BTreeMap::from([(0, 0)]);
        let (mut x, mut y) = (0, 0);
        for (s, t) in a.iter().zip(b) {
            if s.start != x || t.start != y || s.end <= x || t.end <= y {
                return None;
            }
            (x, y) = (s.end, t.end);
            boundaries.insert(x, y);
        }
        if x != source.total || y != target.total {
            return None;
        }
        if x == y {
            return boundaries
                .iter()
                .all(|(u, v)| u == v)
                .then(|| Self::identity(x));
        }
        Some(Self {
            source_columns: x,
            target_columns: y,
            boundaries: Some(boundaries),
        })
    }
    /// 合成连续多页的映射，只继承两次投影均有证据的边界。
    pub(super) fn compose(&self, next: &Self) -> Option<Self> {
        if self.target_columns != next.source_columns {
            return None;
        }
        let boundaries = match (&self.boundaries, &next.boundaries) {
            (None, _) => return Some(next.clone()),
            (_, None) => return Some(self.clone()),
            (Some(a), Some(b)) => a
                .iter()
                .filter_map(|(&s, t)| Some((s, *b.get(t)?)))
                .collect(),
        };
        Some(Self {
            source_columns: self.source_columns,
            target_columns: next.target_columns,
            boundaries: Some(boundaries),
        })
    }
    /// 只在源区间内标记完全一致时投影，输出待合并的连续区间。
    pub(super) fn flags(&self, flags: &Value) -> Option<Vec<(usize, usize)>> {
        let values = flags.as_array()?;
        if values.len() != self.source_columns
            || !values.iter().all(|v| matches!(v.as_u64(), Some(0 | 1)))
        {
            return None;
        }
        let mut ranges: Vec<(usize, usize)> = vec![];
        let mut append = |start, end| {
            if let Some(last) = ranges.last_mut()
                && last.1 == start
            {
                last.1 = end
            } else {
                ranges.push((start, end))
            }
        };
        if let Some(edges) = &self.boundaries {
            let mut prev = (0, 0);
            for (&end, &dst) in edges.range(1..) {
                let (start, from) = prev;
                if end > values.len() || from >= dst || dst > self.target_columns {
                    return None;
                }
                let first = &values[start];
                if values[start..end].iter().any(|v| v != first) {
                    return None;
                }
                if first == 1 {
                    append(from, dst)
                }
                prev = (end, dst)
            }
            if prev != (self.source_columns, self.target_columns) {
                return None;
            }
        } else {
            for (i, v) in values.iter().enumerate() {
                if v == 1 {
                    append(i, i + 1)
                }
            }
        }
        Some(ranges)
    }
    /// 只改写确有变化的跨度。未映射的内部边界使整个候选失效。
    fn apply(&self, grid: &Grid, state: &mut TableMergeState) -> Option<()> {
        if let Some(edges) = &self.boundaries {
            for c in grid.rows.iter().flatten() {
                let w = edges.get(&c.end)?.checked_sub(*edges.get(&c.start)?)?;
                if w != c.end - c.start {
                    state.doc[c.node?]
                        .attrs
                        .insert("colspan".into(), w.to_string());
                }
            }
        }
        Some(())
    }
}
/// 按更宽的逻辑列建立共同网格。校验失败时调用方丢弃临时树。
pub(super) fn align(
    previous: &mut TableMergeState,
    current: &mut TableMergeState,
    head: usize,
) -> Option<(ColumnMapping, ColumnMapping)> {
    let a = scan(
        &previous.doc,
        &previous.rows,
        None,
        Some(previous.total_cols),
    )?;
    let b = scan(&current.doc, &current.rows, None, Some(current.total_cols))?;
    let last = previous.rows.len().checked_sub(1)?;
    let (left, right) = if a.total >= b.total {
        (
            ColumnMapping::identity(a.total),
            ColumnMapping::boundary(&b, head, &a, last)?,
        )
    } else {
        (
            ColumnMapping::boundary(&a, last, &b, head)?,
            ColumnMapping::identity(b.total),
        )
    };
    left.apply(&a, previous)?;
    right.apply(&b, current)?;
    Some((left, right))
}
