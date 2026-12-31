//! 利用视觉同行、短引导行和相邻栏位恢复被拆开的正文组件。
use super::{merge::*, *};
use lines::merge::find;
/// 独立项目符号、时间和括号序号只连接同基线最近的合格正文。
pub(super) fn prefixes(blocks: Vec<Assembled>, size: Size) -> Vec<Assembled> {
    let mut changes = Merges::default();
    for (i, p) in blocks.iter().enumerate() {
        if changes.used.contains(&i) || p.kind() != "text" || p.count() != 1 {
            continue;
        }
        let text = p.text().trim();
        let bullet = matches!(text, "•" | "●" | "▪") && p.flag("_protected_hard_break_before");
        if !bullet && !re!(r"^(?:[（(]\s*\d{1,3}|\d{1,2}\s*[:：]\s*\d{2})$").is_match(text) {
            continue;
        }
        let a = p.first();
        let h = p.em(depth(a).max(0.1));
        let max = if bullet { 3.5 * h } else { 1.25 * h };
        let min = if bullet {
            2. * h
        } else {
            0.15 * p.page_width(size)
        };
        let best = blocks
            .iter()
            .enumerate()
            .filter_map(|(j, q)| {
                if i == j
                    || changes.used.contains(&j)
                    || q.kind() != "text"
                    || q.direction() != p.direction()
                {
                    return None;
                }
                let b = q.local_rows().next()?;
                let gap = b[0] - a[2];
                ((0.0..=max).contains(&gap)
                    && width(b) >= min
                    && geo::axis_overlap(a, b, 1, true) >= 0.5)
                    .then_some((gap, j))
            })
            .min_by(|x, y| x.partial_cmp(y).unwrap());
        if let Some((_, j)) = best {
            changes.insert(&[i, j], group(&blocks, &[i, j], true));
        }
    }
    changes.finish(blocks)
}
/// 对较长组件只允许末行和下一组件首行在同一视觉行中首尾相接。
fn boundary(a: &Assembled, b: &Assembled, h: f64) -> bool {
    if a.count().max(b.count()) < 3 || a.count() + b.count() > 6 || !a.same_lane(b, h) {
        return false;
    }
    let (first, last) = if a.bbox()[1] <= b.bbox()[1] {
        (a, b)
    } else {
        (b, a)
    };
    let key = |r: &Box4| [cy(*r), r[0]];
    let x = first
        .local_rows()
        .rev()
        .max_by(|a, b| key(a).partial_cmp(&key(b)).unwrap())
        .unwrap();
    let y = last
        .local_rows()
        .min_by(|a, b| key(a).partial_cmp(&key(b)).unwrap())
        .unwrap();
    overlap(x, y) >= 0.7
        && (-0.2 * h..=0.75 * h).contains(&(y[0] - x[2]))
        && depth(geo::union_pair(a.bbox(), b.bbox())) <= 6. * h
}
/// 重叠的短正文或跨块视觉行可合并；不可越过较晚组件的硬边界。
pub(super) fn overlaps(blocks: Vec<Assembled>, size: Size) -> Vec<Assembled> {
    let mut changes = Merges::default();
    let valid = |v: &Assembled| {
        v.kind() == "text"
            && (1..=5).contains(&v.count())
            && width(v.bbox()) >= 0.3 * v.page_width(size)
    };
    for (i, p) in blocks.iter().enumerate() {
        if changes.used.contains(&i) || !valid(p) {
            continue;
        }
        let a = p.bbox();
        let ph = p.em(depth(a));
        for (j, q) in blocks.iter().enumerate().skip(i + 1) {
            if changes.used.contains(&j) || q.direction() != p.direction() || !valid(q) {
                continue;
            }
            let late = if p.key() >= q.key() { p } else { q };
            if late.flag("_hard_break_before") || p.font_conflict(q) {
                continue;
            }
            let b = q.bbox();
            let h = ph.max(q.em(depth(b))).max(0.1);
            let compact = p.count().max(q.count()) <= 2
                && p.count().min(q.count()) == 1
                && (a[0] - b[0]).abs() <= h
                && overlap(a, b) >= 0.5
                && geo::axis_overlap(a, b, 0, true) >= 0.75
                && depth(geo::union_pair(a, b)) <= 4. * h;
            if compact || boundary(p, q, h) {
                changes.insert(&[i, j], group(&blocks, &[i, j], false));
                break;
            }
        }
    }
    changes.finish(blocks)
}
/// 连接两个分量，保留起点的分量标识。
fn link(parents: &mut [usize], i: usize, j: usize) {
    let a = find(parents, i);
    let b = find(parents, j);
    parents[b] = a;
}
struct Spatial<'a> {
    blocks: &'a [Assembled],
    ids: &'a [usize],
    h: f64,
    w: f64,
}
impl Spatial<'_> {
    /// 已合并短引导行和宽正文的块可直接作为分节起点。
    fn wide(&self, i: usize) -> bool {
        let p = &self.blocks[i];
        let mut rows = p.local_rows();
        let (Some(a), Some(b)) = (rows.next(), rows.next()) else {
            return false;
        };
        let w = p.interval().map_or(self.w, |[x, y]| y - x);
        width(a) <= 0.35 * w && width(b) >= (0.25 * w).max(1.8 * width(a))
    }
    /// 寻找与短起始行对齐、未被其他组件阻断的宽行。
    fn opener(&self, i: usize) -> Option<usize> {
        let p = &self.blocks[i];
        if p.count() != 1 {
            return None;
        }
        let a = p.first();
        self.ids
            .iter()
            .filter_map(|&j| {
                let q = &self.blocks[j];
                if i == j || q.flag("_hard_break_before") || !p.same_lane(q, self.h) {
                    return None;
                }
                let b = q.first();
                let gap = b[1] - a[3];
                let w = p.compatible_width(q, self.h).unwrap_or(self.w);
                ((0.0..=0.75 * self.h).contains(&gap)
                    && (b[0] - a[0]).abs() <= 0.75 * self.h
                    && width(a) <= 0.35 * w
                    && width(b) >= 0.6 * w
                    && !skips(self.blocks, i, j, self.h))
                .then_some((gap, j))
            })
            .min_by(|a, b| a.partial_cmp(b).unwrap())
            .map(|v| v.1)
    }
    /// 查找同栏相邻正文，或仅在并栏排版中允许有较大间距的收短尾行。
    fn next(&self, i: usize, starts: &BTreeSet<usize>, tail: bool) -> Option<usize> {
        let p = &self.blocks[i];
        let a = p.last();
        let limit = 0.75 * self.h;
        let h = if tail { self.h } else { limit / 0.75 };
        self.ids
            .iter()
            .filter_map(|&j| {
                let q = &self.blocks[j];
                if i == j
                    || starts.contains(&j)
                    || q.flag("_hard_break_before")
                    || !p.same_lane(q, h)
                {
                    return None;
                }
                let b = q.first();
                let gap = b[1] - a[3];
                let left = (b[0] - a[0]).abs();
                if tail {
                    if gap <= limit
                        || gap > 1.5 * h
                        || q.count() > 2
                        || left > limit
                        || width(b) > 0.85 * width(a)
                        || width(q.last()) > width(b) + 0.5 * h
                    {
                        return None;
                    }
                } else if !(-0.25 * limit..=limit).contains(&gap)
                    || geo::axis_overlap(a, b, 0, true) < 0.5 && left > 3. * limit
                {
                    return None;
                }
                (!skips(self.blocks, i, j, h)).then_some((
                    gap.max(0.),
                    if tail { 0. } else { left },
                    j,
                ))
            })
            .min_by(|a, b| a.partial_cmp(b).unwrap())
            .map(|v| v.2)
    }
    /// 按起始行、紧邻正文、并栏尾行三个顺序构造连通分量。
    fn connect(&self, parents: &mut [usize]) {
        let mut starts = self
            .ids
            .iter()
            .copied()
            .filter(|&i| self.wide(i))
            .collect::<BTreeSet<_>>();
        for &i in self.ids {
            if let Some(j) = self.opener(i) {
                starts.insert(i);
                link(parents, i, j);
            }
        }
        let mut order = self.ids.to_vec();
        order.sort_by(|&a, &b| {
            self.blocks[a]
                .key()
                .partial_cmp(&self.blocks[b].key())
                .unwrap()
        });
        for i in order {
            let root = find(parents, i);
            if starts.iter().any(|&j| find(parents, j) == root)
                && let Some(j) = self.next(i, &starts, false)
            {
                link(parents, i, j);
            }
        }
        for &i in self.ids {
            let a = self.blocks[i].bbox();
            if self.ids.iter().any(|&j| {
                let b = self.blocks[j].bbox();
                i != j && (b[0] >= a[2] || a[0] >= b[2]) && geo::axis_overlap(a, b, 1, false) > 0.
            }) && let Some(j) = self.next(i, &starts, true)
            {
                link(parents, i, j);
            }
        }
    }
}
/// 每种方向单独构造非跨栏相邻关系，再按原始首位置写回。
pub(super) fn spatial(blocks: Vec<Assembled>, size: Size) -> Vec<Assembled> {
    let mut candidates = BTreeMap::<i32, Vec<usize>>::new();
    for (i, p) in blocks.iter().enumerate() {
        if p.kind() == "text" && p.count() > 0 {
            candidates.entry(p.direction()).or_default().push(i);
        }
    }
    let mut parents = (0..blocks.len()).collect::<Vec<_>>();
    for ids in candidates.values().filter(|v| v.len() >= 2) {
        let heights = ids
            .iter()
            .flat_map(|&i| blocks[i].heights())
            .collect::<Vec<_>>();
        let h = if heights.is_empty() {
            1.
        } else {
            median(heights)
        };
        Spatial {
            blocks: &blocks,
            ids,
            h,
            w: blocks[ids[0]].page_width(size),
        }
        .connect(&mut parents);
    }
    let mut components = BTreeMap::<usize, Vec<usize>>::new();
    for i in 0..blocks.len() {
        components.entry(find(&mut parents, i)).or_default().push(i);
    }
    let mut changes = Merges::default();
    for ids in components.values().filter(|v| v.len() > 1) {
        changes.insert(ids, group(&blocks, ids, false));
    }
    changes.finish(blocks)
}
