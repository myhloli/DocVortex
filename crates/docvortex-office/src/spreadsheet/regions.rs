//! 将原始稀疏坐标、合并信息和媒体位置送入统一的区域发现引擎。
use super::{Position, Range, Sheet, Visuals};
use docvortex_core::spreadsheet_regions::{RegionInput, select_regions};
use docvortex_schema::{Result, invalid};
use std::collections::{BTreeSet, HashMap, HashSet};

const OVERHANG: i64 = 64;
/// 只用实际出现的点计算内容边界，不采信写入器的整表 dimension。
fn extent(points: &BTreeSet<Position>) -> Option<Range> {
    let &(top, left) = points.first()?;
    let mut r = Range {
        top,
        left,
        bottom: top,
        right: left,
    };
    for &(row, col) in points {
        r.bottom = row;
        r.left = r.left.min(col);
        r.right = r.right.max(col)
    }
    Some(r)
}
/// 只在指定行列范围迭代现有坐标。
fn within(points: &BTreeSet<Position>, r: Range) -> impl Iterator<Item = Position> + '_ {
    points
        .range((r.top, r.left)..=(r.bottom, r.right))
        .copied()
        .filter(move |p| r.contains(*p))
}

#[derive(Default)]
pub(super) struct Merges {
    pub spans: HashMap<Position, Position>,
    pub hidden: HashSet<Position>,
}
impl Merges {
    /// 区域范围已在工作簿读取时累计限额，只存储实际合并占用的坐标。
    fn add(&mut self, r: Range) {
        self.spans.insert(
            (r.top, r.left),
            (r.bottom - r.top + 1, r.right - r.left + 1),
        );
        for row in r.top..=r.bottom {
            self.hidden
                .extend((r.left + i64::from(row == r.top)..=r.right).map(|c| (row, c)));
        }
    }
    /// 图表抽取时，合并关系必须由选中行列中的左上角触发。
    pub fn selected(sheet: &Sheet, rows: &[i64], cols: &[i64]) -> Self {
        let mut result = Self::default();
        for r in &sheet.merges {
            let (Ok(i), Ok(j)) = (rows.binary_search(&r.top), cols.binary_search(&r.left)) else {
                continue;
            };
            let rr = &rows[i..rows.partition_point(|v| *v <= r.bottom)];
            let cc = &cols[j..cols.partition_point(|v| *v <= r.right)];
            result
                .spans
                .insert((r.top, r.left), (rr.len() as i64, cc.len() as i64));
            for &row in rr {
                result.hidden.extend(
                    cc.iter()
                        .map(|&col| (row, col))
                        .skip(usize::from(row == r.top)),
                )
            }
        }
        result
    }
    /// 查询覆盖范围包括合并锚点本身。
    fn covers(&self, p: Position) -> bool {
        self.hidden.contains(&p) || self.spans.contains_key(&p)
    }
}

#[derive(Default)]
pub(super) struct Regions {
    pub ranges: Vec<Range>,
    pub merges: Merges,
    extended: Option<(Position, Merges)>,
    original: Vec<Range>,
}
impl Regions {
    /// 保留短合并的完整边界，并把超长空白尾部截到实际内容范围。
    fn normalize(
        &mut self,
        sheet: &Sheet,
        points: &BTreeSet<Position>,
        content: Range,
    ) -> (Position, Vec<Range>) {
        let (max_r, max_c) = (content.bottom, content.right);
        let outside = |r: &Range| {
            r.bottom < content.top || r.top > max_r || r.right < content.left || r.left > max_c
        };
        let mut reach = content;
        for m in sheet.merges.iter().filter(|m| !outside(m)) {
            if m.bottom - max_r < OVERHANG {
                reach.bottom = reach.bottom.max(m.bottom)
            }
            if m.right - max_c < OVERHANG {
                reach.right = reach.right.max(m.right)
            }
        }
        let mut normalized = Vec::new();
        let (mut last_r, mut last_c) = (max_r, max_c);
        let (mut clip_r, mut clip_c) = (false, false);
        for mut m in sheet.merges.iter().copied() {
            if outside(&m)
                && !(reach.contains((m.top, m.left)) && reach.contains((m.bottom, m.right)))
            {
                continue;
            }
            if (m.top < content.top || m.left < content.left) && within(points, m).next().is_none()
            {
                m.top = m.top.max(content.top);
                m.left = m.left.max(content.left)
            }
            self.original.push(m);
            if m.bottom - max_r >= OVERHANG {
                clip_r = true;
                m.bottom = max_r
            }
            if m.right - max_c >= OVERHANG {
                clip_c = true;
                m.right = max_c
            }
            last_r = last_r.max(m.bottom);
            last_c = last_c.max(m.right);
            normalized.push(m);
            if m.top <= m.bottom && m.left <= m.right {
                self.merges.add(m)
            }
        }
        if clip_r && last_r > max_r || clip_c && last_c > max_c {
            let mut extended = Merges::default();
            for mut m in self.original.iter().copied() {
                m.bottom = m.bottom.min(last_r);
                m.right = m.right.min(last_c);
                if m.top <= m.bottom && m.left <= m.right {
                    extended.add(m)
                }
            }
            self.extended = Some(((max_r, max_c), extended))
        }
        ((last_r, last_c), normalized)
    }
    /// 当相邻短合并延长了表格边界时，恢复被裁掉的对应覆盖格。
    pub fn lookup(&self, r: Range) -> &Merges {
        if let Some(((row, col), ext)) = &self.extended
            && (r.bottom > *row || r.right > *col)
        {
            return ext;
        }
        &self.merges
    }
    /// 统计区域内部合并锚点的最长短尾，避免文档声明的整列空白进入表格。
    fn tail(&self, r: Range, occupied: i64, vertical: bool) -> i64 {
        let edge = if vertical { r.bottom } else { r.right };
        let mut long = edge >= occupied + OVERHANG;
        let mut short = occupied;
        let lo = self
            .original
            .partition_point(|m| (m.top, m.left) < (r.top, r.left));
        for m in self.original[lo..]
            .iter()
            .take_while(|m| m.top <= r.bottom)
            .filter(|m| r.contains((m.top, m.left)))
        {
            let end = if vertical { m.bottom } else { m.right };
            if end >= occupied + OVERHANG {
                long = true
            } else {
                short = short.max(end)
            }
        }
        if long { edge.min(short) } else { edge }
    }
    /// 只有所有占用行或列均处于合并格内时，才保留空白尾部。
    fn trim(&self, points: &BTreeSet<Position>, r: Range) -> Range {
        if self.original.is_empty() {
            return r;
        }
        let (mut rows, mut cols) = (BTreeSet::new(), BTreeSet::new());
        for (row, col) in within(points, r) {
            rows.insert(row);
            cols.insert(col);
        }
        let (Some(&row), Some(&col)) = (rows.last(), cols.last()) else {
            return r;
        };
        let merged = self.lookup(r);
        let mut out = r;
        if r.right > col {
            out.right = (col + 1..=self.tail(r, col, false))
                .rev()
                .find(|&c| rows.iter().all(|&v| merged.covers((v, c))))
                .unwrap_or(col)
        }
        if r.bottom > row {
            out.bottom = (row + 1..=self.tail(r, row, true))
                .rev()
                .find(|&v| cols.iter().all(|&c| merged.covers((v, c))))
                .unwrap_or(row)
        }
        out
    }
    /// 单元格值决定搜索起点，媒体和公式参与语义打分但不会单独生成新表。
    pub fn discover(sheet: &Sheet, visuals: &Visuals) -> Result<Self> {
        let mut result = Self::default();
        let mut starts = vec![];
        let mut semantic = HashSet::new();
        for (&p, c) in &sheet.cells {
            let Some(value) = &c.value else { continue };
            starts.push(p);
            if !value.contains("DISPIMG") && !value.trim().is_empty() {
                semantic.insert(p);
            }
        }
        if starts.is_empty() {
            return Ok(result);
        }
        let mut points: BTreeSet<_> = starts.iter().copied().collect();
        for &p in visuals.media.keys().chain(visuals.math.keys()) {
            if (0..1048576).contains(&p.0) && (0..16384).contains(&p.1) {
                points.insert(p);
                semantic.insert(p);
            }
        }
        let content = extent(&points).unwrap();
        let ((max_row, max_col), merges) = result.normalize(sheet, &points, content);
        result.original.sort_unstable_by_key(|m| (m.top, m.left));
        let input = RegionInput {
            content_points: starts.clone(),
            starts,
            semantic_positions: semantic.into_iter().collect(),
            content_rectangles: merges
                .into_iter()
                .filter(|m| m.top <= m.bottom && m.left <= m.right)
                .map(|m| [m.top, m.bottom, m.left, m.right])
                .collect(),
            spans: result
                .merges
                .spans
                .iter()
                .map(|(&(r, c), &(h, w))| (r, c, h, w))
                .collect(),
            max_row,
            max_col,
        };
        let selected = select_regions(input, None, false, false).map_err(invalid)?;
        result.ranges = selected
            .regions
            .into_iter()
            .map(|r| {
                result.trim(
                    &points,
                    Range {
                        top: r.row_start,
                        left: r.col_start,
                        bottom: r.row_end,
                        right: r.col_end,
                    },
                )
            })
            .collect();
        Ok(result)
    }
}
