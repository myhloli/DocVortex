//! 在页面转正坐标系中判断普通栏、嵌套栏、跨栏行和短续行。
use super::*;
use docvortex_core::rule_text as rt;
#[derive(Default, Clone)]
pub(crate) struct Lane<'a> {
    pub left: f64,
    pub right: f64,
    pub rows: Vec<Row<'a>>,
    pub span: bool,
}
impl<'a> Lane<'a> {
    /// 用锚点间隔新建空栏。
    pub fn new((left, right): (f64, f64)) -> Self {
        Self {
            left,
            right,
            ..Default::default()
        }
    }
    /// 获取当前栏的横向边界。
    pub fn bounds(&self) -> (f64, f64) {
        (self.left, self.right)
    }
    /// 续行的范围会扩展原有跨栏区间。
    fn append(&mut self, row: Row<'a>) {
        self.left = self.left.min(row.b[0]);
        self.right = self.right.max(row.b[2]);
        self.rows.push(row)
    }
}
/// 由已排序中心序列的中值判定本行是否属于同一个窄栏。
fn center(rows: &[Row<'_>]) -> f64 {
    let n = rows.len();
    let x = |i: usize| geo::center(rows[i].b)[0];
    if n % 2 == 1 {
        x(n / 2)
    } else {
        (x(n / 2 - 1) + x(n / 2)) / 2.
    }
}
/// 返回有足够重复支持、纵向重合和栏间距的最佳双栏带。
fn nested<'a>(
    anchors: &[Row<'a>],
    width: f64,
    h: f64,
    outer: f64,
    enhanced: bool,
) -> Option<(Vec<Lane<'a>>, (f64, f64))> {
    let mut candidates = anchors
        .iter()
        .copied()
        .filter(|r| {
            r.line.semantic_type.is_none()
                && r.width() >= (4. * r.h).max(0.12 * width)
                && r.width() <= 0.62 * outer
        })
        .collect::<Vec<_>>();
    if candidates.len() < 6 {
        return None;
    }
    candidates.sort_by(|a, b| geo::center(a.b)[0].total_cmp(&geo::center(b.b)[0]));
    let mut clusters: Vec<Vec<Row>> = vec![];
    for r in candidates {
        let c = geo::center(r.b)[0];
        if let Some(last) = clusters
            .last_mut()
            .filter(|last| (c - center(last)).abs() <= (2. * h).max(0.06 * width))
        {
            last.push(r)
        } else {
            clusters.push(vec![r])
        }
    }
    let groups = clusters
        .iter()
        .filter(|g| g.len() >= 3)
        .map(|g| {
            let x = |i: usize| median(g.iter().map(|r| r.b[i]).collect());
            let b = g.iter().map(|r| r.b).reduce(geo::union_pair).unwrap();
            (g.len(), [x(0), b[1], x(2), b[3]])
        })
        .collect::<Vec<_>>();
    let mut best = None;
    for (i, &(n, a)) in groups.iter().enumerate() {
        for &(m, b) in groups
            .iter()
            .skip(i + 1)
            .take(if enhanced { usize::MAX } else { 1 })
        {
            let gap = b[0] - a[2];
            let overlap = a[3].min(b[3]) - a[1].max(b[1]);
            if gap < (0.75 * h).max(6.) || overlap < 2. * h || b[2] - a[0] < 0.55 * outer {
                continue;
            }
            let score = (n.min(m), overlap, gap);
            if best.as_ref().is_none_or(|&(s, _, _)| score > s) {
                best = Some((score, a, b));
            }
        }
    }
    best.map(|(_, a, b)| {
        (
            vec![Lane::new((a[0], a[2])), Lane::new((b[0], b[2]))],
            (a[1].min(b[1]) - 0.5 * h, a[3].max(b[3]) + 0.5 * h),
        )
    })
}
/// 依据和原始边界对齐的正文行修正栏宽，发生交错时两栏平分。
fn expand(lanes: &mut [Lane], tol: f64) {
    let t = (0.5 * tol).max(1.);
    for lane in lanes.iter_mut() {
        let (l, r) = lane.bounds();
        for row in &lane.rows {
            let b = row.b;
            if row.line.semantic_type.is_none() && ((b[0] - l).abs() <= t || (b[2] - r).abs() <= t)
            {
                lane.left = lane.left.min(b[0]);
                lane.right = lane.right.max(b[2]);
            }
        }
    }
    let mut ids = (0..lanes.len()).collect::<Vec<_>>();
    ids.sort_by(|&a, &b| lanes[a].left.total_cmp(&lanes[b].left));
    for pair in ids.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let (r, l) = (lanes[a].right, lanes[b].left);
        if r >= l - tol {
            let mid = (r + l) / 2.;
            lanes[a].right = r.min(mid);
            lanes[b].left = l.max(mid)
        }
    }
}
/// 相邻两行的字号、字体、字重和净空必须同时支持续排。
fn continuation(a: Row, b: Row, h: f64) -> bool {
    (-0.25 * h..=0.75 * h).contains(&a.gap(b))
        && a.h.max(b.h) / a.h.min(b.h) <= 1.35
        && a.line.title_compatible(b.line)
}
/// 具有同高度并排正文时，短行不作为跨栏内容的结尾。
fn parallel(lanes: &[Lane], row: Row) -> bool {
    lanes
        .iter()
        .flat_map(|l| &l.rows)
        .any(|r| r.i != row.i && geo::axis_overlap(r.b, row.b, 1, true) >= 0.5)
}
/// 回收反复出现的缩进尾行，然后按视觉顺序接回跨栏段落的末行。
fn span_tails<'a>(lanes: &mut [Lane<'a>], span: &mut Lane<'a>, h: f64) {
    if lanes.len() < 2 {
        return;
    }
    let mut rows = span.rows.clone();
    rows.sort_by(Row::cmp);
    let mut indents = vec![];
    for (i, &r) in rows.iter().enumerate() {
        let bottom = rows.get(i + 1).map_or(f64::INFINITY, |r| r.b[1]);
        for (j, lane) in lanes.iter().enumerate() {
            for &s in &lane.rows {
                let indent = s.b[0] - r.b[0];
                if r.line.semantic_type == s.line.semantic_type
                    && s.b[1] > r.b[1]
                    && s.b[1] < bottom
                    && (0.75 * h..=6. * h).contains(&indent)
                    && continuation(r, s, h)
                    && !parallel(lanes, s)
                {
                    indents.push((indent, j, s))
                }
            }
        }
    }
    if indents.len() >= 2 {
        let mid = median(indents.iter().map(|x| x.0).collect());
        indents.retain(|x| (x.0 - mid).abs() <= (0.75 * h).max(0.25 * mid));
        if indents.len() >= 2 {
            for (_, j, r) in indents {
                if let Some(k) = lanes[j].rows.iter().position(|v| v.i == r.i) {
                    span.append(lanes[j].rows.remove(k))
                }
            }
        }
    }
    loop {
        span.rows.sort_by(Row::cmp);
        let mut best = None;
        for (j, lane) in lanes.iter().enumerate() {
            for (k, &c) in lane.rows.iter().enumerate() {
                let mut it =
                    span.rows.iter().rev().filter(|s| {
                        s.b[1] < c.b[1] && s.line.semantic_type == c.line.semantic_type
                    });
                let (Some(&b), Some(&a)) = (it.next(), it.next()) else {
                    continue;
                };
                if (a.b[0] - b.b[0]).abs() > 0.75 * h
                    || (b.b[0] - c.b[0]).abs() > 0.75 * h
                    || !continuation(a, b, h)
                    || !continuation(b, c, h)
                    || parallel(lanes, c)
                {
                    continue;
                }
                let score = (c.b[1], b.gap(c).max(0.));
                if best.is_none_or(|(s, _, _)| score < s) {
                    best = Some((score, j, k))
                }
            }
        }
        let Some((_, j, k)) = best else { break };
        span.append(lanes[j].rows.remove(k))
    }
}
/// 通过单一计算内核决定跨栏短尾迁移，原始行号用于回放移动事件。
fn short_tails(lanes: &mut [Lane], h: f64) {
    if lanes.len() < 2 {
        return;
    }
    let mut fonts = HashMap::new();
    let mut rows = vec![];
    let mut data = vec![];
    for (j, l) in lanes.iter().enumerate() {
        for &r in &l.rows {
            let x = r.line;
            if x.semantic_type.is_some() {
                continue;
            }
            let f = x.font_signature.as_ref().map(|key| {
                let n = fonts.len();
                *fonts.entry(key).or_insert(n)
            });
            data.push((
                r.b,
                r.h,
                f,
                x.font_coverage,
                x.dominant_font_weight,
                x.baseline,
                x.restored_inline_cluster,
                x.visual_row_id.map(|i| i as i64),
                x.source_index,
                j,
            ));
            rows.push((j, r));
        }
    }
    let bounds = lanes.iter().map(Lane::bounds).collect::<Vec<_>>();
    for (id, to) in rt::short_tail_destinations(&data, &bounds, h) {
        let (from, r) = rows[id];
        lanes[from].rows.retain(|v| v.i != r.i);
        lanes[to].rows.push(r);
        lanes[to].rows.sort_by(Row::cmp);
    }
}
/// 将局部行分配到支持充分的栏，独立处理嵌套栏带外的行和跨栏文字。
pub(crate) fn infer<'a>(rows: &[Row<'a>], width: f64, h: f64, recalculate: bool) -> Vec<Lane<'a>> {
    if rows.is_empty() {
        return vec![];
    }
    let tol = (0.75 * h).max(3.);
    let data = rows
        .iter()
        .map(|r| {
            let kind = r.line.semantic_type.as_deref();
            let excluded = matches!(
                kind,
                Some("header" | "footer" | "page_number" | "aside_text")
            );
            (
                r.b,
                r.h,
                !excluded,
                excluded || kind == Some("page_footnote"),
            )
        })
        .collect::<Vec<_>>();
    let intervals = rt::supported_lane_intervals(&data, width, h);
    let mut lanes = intervals
        .iter()
        .map(|&(l, r, _)| Lane::new((l, r)))
        .collect::<Vec<_>>();
    let mut band = None;
    if lanes.len() == 1 {
        let anchors = rows
            .iter()
            .zip(&data)
            .filter_map(|(r, d)| d.2.then_some(*r))
            .collect::<Vec<_>>();
        let b = anchors.iter().map(|r| r.b).reduce(geo::union_pair);
        let outer = if recalculate {
            b.map_or(0., |b| b[2] - b[0])
        } else {
            lanes[0].right - lanes[0].left
        };
        if let Some((inner, area)) = nested(&anchors, width, h, outer.max(0.1), recalculate) {
            lanes = inner;
            band = Some(area)
        }
    }
    let bounds = lanes.iter().map(Lane::bounds).collect::<Vec<_>>();
    let targets = rt::lane_assignments(&data, &bounds, tol, band);
    let mut fallback = Lane::new((intervals[0].0, intervals[0].1));
    let mut span = Lane {
        span: true,
        left: f64::INFINITY,
        right: f64::NEG_INFINITY,
        ..Default::default()
    };
    for (&row, target) in rows.iter().zip(targets) {
        match target {
            Some(i) if i == lanes.len() => fallback.rows.push(row),
            Some(i) => lanes[i].rows.push(row),
            None => span.append(row),
        }
    }
    if band.is_some() {
        lanes.retain(|l| !l.rows.is_empty())
    }
    if recalculate {
        expand(&mut lanes, tol)
    }
    if !fallback.rows.is_empty() {
        lanes.push(fallback)
    }
    if !span.rows.is_empty() {
        span_tails(&mut lanes, &mut span, h);
        lanes.push(span)
    }
    short_tails(&mut lanes, h);
    lanes
}
