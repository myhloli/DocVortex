//! 横线限定的分数先按上下支撑合并，再切开多层等式，最后仅连接同栏的相邻分量。
use super::*;
use unicode_normalization::UnicodeNormalization;
struct Plane<'a, 's> {
    rows: &'a [Row<'s>],
    prose: &'a [Row<'s>],
    layout: &'a layout::Layout<'s>,
    h: f64,
    grid: Vec<Size>,
    obstacles: Vec<Box4>,
    tags: Ids,
}
type Bars = Vec<(Ids, f64)>;
struct Piece {
    b: Box4,
    ids: Ids,
    bars: Vec<f64>,
}
/// 优先使用中心所在的实栏，跨栏时再用版面回退区间。
pub(in crate::formula) fn corridor(layout: &layout::Layout, b: Box4) -> Size {
    layout
        .lanes
        .iter()
        .find(|l| (l.left..=l.right).contains(&cx(b)))
        .map(|l| [l.left, l.right])
        .or_else(|| layout.corridor(b))
        .unwrap_or([0., layout.width])
}
/// 多组上下对齐的等号在横向重复时构成并排面板，不作共同分数。
fn grids(rows: &[Row], groups: &[Ids], h: f64) -> Vec<Size> {
    let mut panels = Vec::<[f64; 3]>::new();
    let mut grid = vec![];
    for g in groups {
        let starts = g
            .iter()
            .map(|&i| rows[i])
            .filter(|r| {
                r.width() >= 3. * h && r.line.text.trim_end_matches(ucd::is_space).ends_with('=')
            })
            .map(|r| r.b)
            .collect::<Vec<_>>();
        for a in &starts {
            for b in &starts {
                if (a[0] - b[0]).abs() >= h || b[1] - a[1] <= 2. * h || b[1] - a[1] >= 8. * h {
                    continue;
                }
                if panels.iter().any(|&[x, y, z]| {
                    (x - a[0]).abs() > 5. * h && (y - a[1]).abs() < h && (z - b[1]).abs() < h
                }) {
                    grid.push([a[1] - 2. * h, b[3] + 2. * h])
                }
                panels.push([a[0], a[1], b[1]])
            }
        }
    }
    grid
}
impl Plane<'_, '_> {
    /// 将候选局部编号集合还原为联合墨迹框。
    fn bounds(&self, ids: &Ids) -> Box4 {
        union(ids.iter().map(|&i| self.rows[i].b)).unwrap()
    }
    /// 不跨越正文或图表，合并后不能覆盖原来各个分量均未触及的独立项。
    fn collision(&self, joined: &Ids, groups: &[&Ids]) -> bool {
        let parts = groups.iter().map(|g| self.bounds(g)).collect::<Vec<_>>();
        let b = union(parts.iter().copied()).unwrap();
        self.obstacles.iter().any(|&a| intersects(b, a))
            || self.prose.iter().any(|p| intersects(b, p.b))
            || self.rows.iter().enumerate().any(|(i, r)| {
                !joined.contains(&i)
                    && geo::overlap(r.b, b, false) >= 0.35
                    && parts.iter().all(|&a| geo::overlap(r.b, a, false) < 0.35)
            })
    }
    /// 获取一个分数的上下支撑和附着于分子的数字指数。
    fn fraction(&self, b: Box4) -> Option<(Ids, f64)> {
        let h = self.h;
        let [x, right] = corridor(self.layout, b);
        let y = cy(b);
        if !(0.4 * h..=0.75 * (right - x)).contains(&width(b))
            || self.obstacles.iter().any(|&v| intersects(b, v))
            || self.grid.iter().any(|&[lo, hi]| (lo..=hi).contains(&y))
        {
            return None;
        }
        let mut above = Ids::new();
        let mut below = Ids::new();
        for (i, r) in self.rows.iter().enumerate() {
            let a = r.b;
            let up = (0.0..=0.85 * h).contains(&(y - a[3]));
            let down = (0.0..=0.85 * h).contains(&(a[1] - y));
            if !(up || down)
                || geo::axis_overlap(a, b, 0, true) <= 0.
                || a[0] < b[0] - h && a[2] > b[2] + h
                || self.layout.separated(a, b)
            {
                continue;
            }
            if up {
                above.insert(i);
            } else {
                below.insert(i);
            }
        }
        if above.is_empty() || below.is_empty() {
            return None;
        }
        for (i, r) in self.rows.iter().enumerate() {
            let a = r.b;
            if !above.contains(&i)
                && (b[0]..=b[2]).contains(&cx(a))
                && re!(r"^\d+$").is_match(r.line.text.trim_matches(ucd::is_space))
                && above.iter().any(|&j| {
                    let v = self.rows[j].b;
                    (0.0..=0.45 * h).contains(&(a[0] - v[2]))
                        && (cy(a) - v[1]).abs() < 0.45 * h
                        && a[3] <= cy(v)
                })
            {
                below.insert(i);
            }
        }
        above.append(&mut below);
        Some((above, y))
    }
    /// 两个近乎等高的分数只有共享原分量且中间有可见运算符才合并。
    fn connect_bars(&self, bars: &mut Bars, groups: &[Ids]) {
        let h = self.h;
        for pos in 0..bars.len() {
            let (left, right) = bars.split_at_mut(pos + 1);
            let (ids, y) = &mut left[pos];
            for (other, z) in right {
                if (*y - *z).abs() > 0.45 * h
                    || !groups
                        .iter()
                        .any(|g| !g.is_disjoint(ids) && !g.is_disjoint(other))
                {
                    continue;
                }
                let (mut a, mut b) = (self.bounds(ids), self.bounds(other));
                if a[0] > b[0] {
                    std::mem::swap(&mut a, &mut b)
                }
                if b[0] - a[2] > 2.5 * h {
                    continue;
                }
                let between = self
                    .rows
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| {
                        matches!(
                            r.line.text.trim_matches(ucd::is_space),
                            "=" | "·" | "×" | "+" | "−"
                        ) && (a[2]..=b[0]).contains(&cx(r.b))
                            && (cy(r.b) - *y).abs() <= 0.65 * h
                    })
                    .map(|(i, _)| i)
                    .collect::<Ids>();
                if !between.is_empty() {
                    ids.extend(other.iter().copied());
                    ids.extend(between)
                }
            }
        }
    }
    /// 同一个分数连接多个原始分量时，阻止第二个编号及原本独立的文字进入。
    fn combine(&self, bars: &Bars, mut groups: Vec<Ids>) -> Vec<Ids> {
        for (ids, _) in bars {
            let matches = groups
                .iter()
                .filter(|g| !g.is_disjoint(ids))
                .collect::<Vec<_>>();
            if matches.len() < 2
                || matches
                    .iter()
                    .filter(|g| !g.is_disjoint(&self.tags))
                    .nth(1)
                    .is_some()
            {
                continue;
            }
            let joined = matches
                .iter()
                .flat_map(|g| g.iter().copied())
                .collect::<Ids>();
            if !self.collision(&joined, &matches) {
                groups.retain(|g| g.is_disjoint(ids));
                groups.push(joined)
            }
        }
        groups
    }
    /// 对一个纵向层级寻找等号左端，按最近分数线归属；过大水平空隙中止切行。
    fn level(&self, rhs: &Ids, y: f64, levels: &[f64]) -> Option<Ids> {
        let h = self.h;
        let right = self.bounds(rhs);
        if !self.rows.iter().any(|r| {
            r.line.text.trim_end_matches(ucd::is_space).ends_with('=')
                && (0.0..=2. * h).contains(&(right[0] - r.b[2]))
                && (cy(r.b) - y).abs() <= 0.6 * h
        }) {
            return None;
        }
        let left = self
            .rows
            .iter()
            .filter(|r| {
                r.line
                    .text
                    .split_once('=')
                    .is_some_and(|(s, _)| !s.trim_matches(ucd::is_space).is_empty())
                    && r.b[2] <= right[0]
                    && (cy(r.b) - y).abs() <= 0.6 * h
            })
            .map(|r| r.b[0])
            .reduce(f64::max)
            .unwrap_or(right[0] - 2. * h);
        let group = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                let v = cy(r.b);
                left <= r.b[0]
                    && r.b[2] <= right[2] + 0.2 * h
                    && (v - y).abs() <= 1.4 * h
                    && levels
                        .iter()
                        .copied()
                        .min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs()))
                        == Some(y)
            })
            .map(|(i, _)| i)
            .collect::<Ids>();
        if !rhs.is_subset(&group) {
            return None;
        }
        let first = group
            .iter()
            .map(|&i| self.rows[i])
            .min_by(|a, b| a.b[0].total_cmp(&b.b[0]))?;
        if first
            .line
            .text
            .trim_start_matches(ucd::is_space)
            .starts_with(['·', '×', '÷', '∕', '/'])
            && self.rows.iter().enumerate().any(|(i, r)| {
                !group.contains(&i)
                    && (0.0..=2.2 * h).contains(&(r.b[0] - right[2]))
                    && (cy(r.b) - y).abs() <= h
            })
        {
            return None;
        }
        let mut boxes = group.iter().map(|&i| self.rows[i].b).collect::<Vec<_>>();
        boxes.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut edge = boxes[0][2];
        for b in &boxes[1..] {
            if b[0] - edge > 2.2 * h {
                return None;
            }
            edge = edge.max(b[2])
        }
        let b = self.bounds(&group);
        if self.obstacles.iter().any(|&v| intersects(b, v))
            || self.prose.iter().any(|p| intersects(b, p.b))
            || group.intersection(&self.tags).nth(1).is_some()
        {
            return None;
        }
        Some(group)
    }
    /// 多层分数必须能完整分配给互不截断的等式行，任一层失败都保留原分量。
    fn split(&self, bars: &Bars, mut groups: Vec<Ids>) -> Vec<Ids> {
        for g in groups.clone() {
            if !groups.contains(&g) {
                continue;
            }
            let mut levels = bars
                .iter()
                .filter(|(ids, _)| ids.is_subset(&g))
                .map(|&(_, y)| y)
                .collect::<Vec<_>>();
            levels.sort_by(f64::total_cmp);
            levels.dedup();
            if levels.len() < 2 || levels.windows(2).any(|w| w[1] - w[0] < 2. * self.h) {
                continue;
            }
            let Some(rows) = levels
                .iter()
                .map(|&y| {
                    let rhs = bars
                        .iter()
                        .filter(|(ids, z)| *z == y && ids.is_subset(&g))
                        .flat_map(|(ids, _)| ids.iter().copied())
                        .collect();
                    self.level(&rhs, y, &levels)
                })
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            let used = rows.iter().flatten().copied().collect::<Ids>();
            if g.is_subset(&used)
                && groups
                    .iter()
                    .all(|old| old.is_subset(&used) || old.is_disjoint(&used))
            {
                groups.retain(|old| old.is_disjoint(&used));
                groups.extend(rows)
            }
        }
        groups
    }
    /// 相邻分量要么共享分式或运算符，要么间隔足够紧密且自身已有数学证据。
    fn adjacent(&self, a: &Piece, b: &Piece) -> bool {
        let h = self.h;
        let dx = b.b[0] - a.b[2];
        let [x, right] = corridor(self.layout, a.b);
        if dx > 0.025 * (right - x)
            && (dx > h
                || !a.ids.iter().map(|&k| self.rows[k]).any(|r| {
                    a.b[2] - r.b[2] <= 0.2 * h
                        && b.bars.iter().any(|&y| (cy(r.b) - y).abs() <= 0.3 * h)
                        && r.line
                            .text
                            .nfkc()
                            .collect::<String>()
                            .trim_end_matches(ucd::is_space)
                            .ends_with('=')
                }))
        {
            return false;
        }
        if dx < 0.
            || !a.ids.is_disjoint(&self.tags) && !b.ids.is_disjoint(&self.tags)
            || self.layout.separated(a.b, b.b)
        {
            return false;
        }
        let (short, tall) = if height(a.b) <= height(b.b) {
            (a, b)
        } else {
            (b, a)
        };
        let y = cy(short.b);
        if geo::axis_overlap(a.b, b.b, 1, true) < 0.25
            && !(tall.b[1]..=tall.b[3]).contains(&y)
            && !tall.bars.iter().any(|v| (y - v).abs() <= 0.75 * h)
        {
            return false;
        }
        let one = a
            .ids
            .iter()
            .map(|&k| self.rows[k])
            .min_by(|x, y| y.b[2].total_cmp(&x.b[2]))
            .unwrap()
            .line
            .text
            .trim_end_matches(ucd::is_space);
        let two = b
            .ids
            .iter()
            .map(|&k| self.rows[k])
            .min_by(|x, y| x.b[0].total_cmp(&y.b[0]))
            .unwrap()
            .line
            .text
            .trim_start_matches(ucd::is_space);
        if re!(r"(?i)^(?:\([a-zivx]+\)|\d+\.(?:\s|$))").is_match(two)
            || [one, two]
                .iter()
                .any(|t| matches!(t.to_ascii_lowercase().as_str(), "and" | "or" | "where"))
        {
            return false;
        }
        if !a.bars.is_empty() || !b.bars.is_empty() {
            return true;
        }
        let op = |c| "=+−-≈≤≥<>·×→∝,".contains(c);
        (one.ends_with(op) || two.starts_with(op) || dx <= 1.5 * h)
            && a.ids
                .union(&b.ids)
                .any(|&i| operator(&self.rows[i].line.text))
    }
    /// 横向比较以初始片段为基准，归属集合随每次成功连接一起更新。
    fn join(&self, groups: Vec<Ids>, bars: &Bars) -> Vec<Ids> {
        let mut pieces = groups
            .into_iter()
            .map(|ids| Piece {
                b: self.bounds(&ids),
                bars: bars
                    .iter()
                    .filter(|(g, _)| g.is_subset(&ids))
                    .map(|v| v.1)
                    .collect(),
                ids,
            })
            .collect::<Vec<_>>();
        pieces.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
        let mut owners = pieces.iter().map(|p| p.ids.clone()).collect::<Vec<_>>();
        let equal = |k: usize| self.rows[k].line.text.trim_matches(ucd::is_space) == "=";
        for (i, a) in pieces.iter().enumerate() {
            if self
                .grid
                .iter()
                .any(|&[lo, hi]| (lo..=hi).contains(&cy(a.b)))
            {
                continue;
            }
            for (j, b) in pieces.iter().enumerate().skip(i + 1) {
                if b.b[0] - a.b[2] > 2. * self.h {
                    break;
                }
                let (one, two) = (&owners[i], &owners[j]);
                if one == two
                    || !one.is_disjoint(&self.tags) && !two.is_disjoint(&self.tags)
                    || !self.adjacent(a, b)
                {
                    continue;
                }
                let mut joined = one.union(two).copied().collect::<Ids>();
                let mut parts = vec![one, two];
                if parts
                    .iter()
                    .any(|v| v.len() == 1 && equal(*v.first().unwrap()))
                {
                    let bounds = self.bounds(&joined);
                    let equals = joined
                        .iter()
                        .filter(|&&k| equal(k))
                        .map(|&k| self.rows[k].b)
                        .collect::<Vec<_>>();
                    for group in &owners {
                        if group.len() != 1 || !joined.is_disjoint(group) {
                            continue;
                        }
                        let k = *group.first().unwrap();
                        let v = self.rows[k].b;
                        if equal(k)
                            && geo::overlap(v, bounds, false) >= 0.95
                            && equals.iter().any(|b| (v[0] - b[0]).abs() <= 0.4 * self.h)
                        {
                            parts.push(group);
                            joined.insert(k);
                        }
                    }
                }
                if self.collision(&joined, &parts) {
                    continue;
                }
                for group in &mut owners {
                    if group.is_subset(&joined) {
                        group.clone_from(&joined)
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        owners.retain(|v| seen.insert(v.clone()));
        owners
    }
}
/// 先恢复分母分子归属，再用等号分行，最后在没有其他正文和图形阻挡的范围拼接。
pub(super) fn assemble<'s>(
    scene: &Scene<'_, 's>,
    layout: &layout::Layout<'s>,
    groups: &[Ids],
    tables: &[Box4],
    visuals: &[Box4],
) -> Vec<Ids> {
    let rows = scene.candidates;
    let p = Plane {
        rows,
        prose: scene.prose,
        layout,
        h: scene.h,
        grid: grids(rows, groups, scene.h),
        obstacles: tables
            .iter()
            .chain(visuals)
            .copied()
            .chain(
                scene
                    .rules
                    .iter()
                    .filter(|r| r.orientation == Orientation::Vertical)
                    .map(|r| r.bbox),
            )
            .collect(),
        tags: rows
            .iter()
            .enumerate()
            .filter_map(|(i, r)| trailing(&r.line.text).is_some().then_some(i))
            .collect(),
    };
    let mut bars = scene
        .rules
        .iter()
        .filter(|r| r.orientation == Orientation::Horizontal)
        .filter_map(|r| p.fraction(r.bbox))
        .collect::<Bars>();
    p.connect_bars(&mut bars, groups);
    let groups = p.combine(&bars, groups.to_vec());
    let groups = p.split(&bars, groups);
    p.join(groups, &bars)
}
