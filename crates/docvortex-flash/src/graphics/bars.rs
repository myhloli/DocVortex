//! 依靠共同零轴、矩形间距及邻接数值识别条形和柱形图，排除闭合表格。
use super::*;
use std::collections::BTreeSet;
/// 选取有颜色且沿同一轴对齐的矩形子路径；单独路径以自己的外框为准。
fn paths(s: &Source, em: f64) -> Vec<(Box4, [bool; 2])> {
    let bounds = regions::tiled(s, &[]);
    let mut out = vec![];
    for p in &s.snap.paths {
        if !p.fill_visible
            || !p
                .fill_rgba
                .is_some_and(|[r, g, b, _]| r.min(g).min(b) < 230)
        {
            continue;
        }
        let r = &p.rectangle_bboxes;
        let (boxes, flags) = if r.len() <= 1 {
            if !(4..=24).contains(&p.segment_count) {
                continue;
            }
            (std::slice::from_ref(&p.bbox), [true, true])
        } else {
            let (x, y) = kernel::compound_baselines(std::slice::from_ref(r), em)[0];
            if !(x || y) {
                continue;
            }
            (r.as_slice(), [x, y])
        };
        for &b in boxes {
            if width(b).max(height(b)) >= 2. * em
                && !bounds
                    .iter()
                    .any(|c| geo::overlap(b, c.bbox, false) >= 0.95)
            {
                out.push((b, flags))
            }
        }
    }
    out
}
/// 沿柱体排列方向延展零轴两端的真实描边。
pub(crate) fn zero(s: &Source, b: Box4, axis: usize, base: f64, em: f64) -> Box4 {
    let a = 1 - axis;
    let length = b[a + 2] - b[a];
    let direction = if axis == 0 {
        Orientation::Vertical
    } else {
        Orientation::Horizontal
    };
    let mut full = b;
    for r in &s.drawings {
        let mut v = r.bbox;
        if r.orientation == direction
            && v[axis + 2] - v[axis] <= 0.25 * em
            && (geo::center(v)[axis] - base).abs() <= 0.35 * em
            && (0.8 * length..=2. * length).contains(&(v[a + 2] - v[a]))
            && geo::axis_overlap(v, b, a, false) >= 0.8 * length
        {
            let pad = r.width.max(0.) / 2.;
            v[a] -= pad;
            v[a + 2] += pad;
            full = geo::union_pair(full, v);
        }
    }
    full
}
static SOURCE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:sources?|notes?|资料来源|数据来源|来源|注)\s*[:：]").unwrap()
});
/// 在图核两侧扩展图例、轮廓字、刻度与小位图，并保护标题和来源行。
fn grow(
    s: &mut Source,
    paths: &[(Box4, [bool; 2])],
    mut b: Box4,
    labels: &[Box4],
    em: f64,
) -> Box4 {
    let anchor = labels.iter().copied().fold(b, geo::union_pair);
    let protected = protect(&mut s.lines, &[anchor], em, &Ids::new());
    for _ in 0..2 {
        let pieces = paths
            .iter()
            .map(|p| p.0)
            .filter(|&v| geo::overlap(v, b, true) >= 0.25);
        let outlines =
            s.snap
                .paths
                .iter()
                .filter(|p| {
                    let a = p.bbox;
                    p.fill_visible
                        && p.segment_count > 24
                        && width(a) <= 0.4 * width(b)
                        && height(a) <= 6. * em
                        && geo::axis_overlap(a, anchor, 0, true) >= 0.5
                        && (0.0..=2. * em).contains(&(a[1] - anchor[3]))
                        && !s.lines.iter().any(|l| {
                            NOTE.is_match(&l.text) && (anchor[3]..=a[3]).contains(&l.bbox[1])
                        })
                })
                .map(|p| p.bbox);
        let images = s.images.iter().copied().filter(|&a| {
            geo::area(a) < 0.4 * s.size[0] * s.size[1]
                && (geo::overlap(a, b, true) >= 0.8
                    || geo::axis_overlap(a, b, 0, true) >= 0.3 && distance(a, b) <= 1.5 * em)
        });
        let text = s
            .lines
            .iter()
            .filter(|l| {
                let a = l.bbox;
                l.semantic_type.is_none()
                    && !protected.contains(&l.source_index)
                    && !SOURCE.is_match(&l.text)
                    && l.text.split_whitespace().take(9).count() <= 8
                    && width(a) <= 0.45 * s.size[0]
                    && (geo::axis_overlap(a, b, 1, true) >= 0.35 && distance(a, b) <= 1.5 * em
                        || !matches!(l.angle, 0 | 90 | 180 | 270)
                            && geo::axis_overlap(a, b, 0, true) >= 0.5
                            && (0.0..=4. * em).contains(&(a[1] - b[3])))
                    && l.height(a) <= 1.25 * em
                    && !chart::FIGURE.is_match(&l.text)
            })
            .map(|l| l.bbox);
        b = pieces
            .chain(outlines)
            .chain(images)
            .chain(text)
            .chain(labels.iter().copied())
            .fold(b, geo::union_pair)
    }
    b
}
/// 需要分离的行带、不同柱长及至少两个没有被填色覆盖的数字。
fn candidate(
    s: &mut Source,
    all: &[(Box4, [bool; 2])],
    members: &[Box4],
    axis: usize,
    base: f64,
    em: f64,
) -> Option<Box4> {
    let a = 1 - axis;
    let mut intervals = members.iter().map(|b| [b[a], b[a + 2]]).collect::<Vec<_>>();
    intervals.sort_by(|x, y| x.partial_cmp(y).unwrap());
    intervals.dedup();
    if !intervals.windows(2).any(|p| p[1][0] - p[0][1] > 0.1 * em) {
        return None;
    }
    let (lo, hi) = members
        .iter()
        .map(|b| b[axis + 2] - b[axis])
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), x| {
            (lo.min(x), hi.max(x))
        });
    if hi - lo < 0.5 * em {
        return None;
    }
    let b = geo::union(members)?;
    if width(b) < 6. * em || height(b) < 3. * em {
        return None;
    }
    let labels = s
        .lines
        .iter()
        .filter(|l| {
            numeric(l, 1)
                && members
                    .iter()
                    .all(|&r| geo::overlap(l.bbox, r, false) < 0.1)
                && distance(l.bbox, b) <= 5. * em
        })
        .map(|l| l.bbox)
        .collect::<Vec<_>>();
    if labels.len() < 2 {
        return None;
    }
    let b = zero(s, b, axis, base, em);
    let b = grow(s, all, b, &labels, em);
    regions::multicolumn(s, em, b).is_empty().then_some(b)
}
/// 先按每个种子两侧对齐票数选基线，再用柱宽与行距分割相邻图形。
pub(super) fn detect(s: &mut Source, em: f64) -> Vec<Box4> {
    let all = paths(s, em);
    let mut out = vec![];
    for axis in 0..2 {
        let a = 1 - axis;
        let edges = if axis == 0 { [0, 2] } else { [3, 1] };
        let bars = all
            .iter()
            .filter(|(b, ok)| {
                let thickness = b[a + 2] - b[a];
                ok[axis]
                    && (0.2 * em..=5. * em).contains(&thickness)
                    && b[axis + 2] - b[axis] >= 1.25 * thickness
            })
            .map(|v| v.0)
            .collect::<Vec<_>>();
        let mut pending = (0..bars.len()).collect::<BTreeSet<_>>();
        let aligned = |i: usize, x: f64| edges.iter().any(|&e| (bars[i][e] - x).abs() <= 0.35 * em);
        while let Some(&seed) = pending.first() {
            let base = edges
                .into_iter()
                .rev()
                .map(|e| bars[seed][e])
                .max_by_key(|&x| pending.iter().filter(|&&i| aligned(i, x)).count())
                .unwrap();
            let mut members = vec![];
            pending.retain(|&i| {
                if aligned(i, base) {
                    members.push(bars[i]);
                    false
                } else {
                    true
                }
            });
            members.sort_by(|x, y| x[a].total_cmp(&y[a]));
            for cluster in
                members.chunk_by(|v, w| w[a] - v[a + 2] <= (5. * em).max(2. * (w[a + 2] - w[a])))
            {
                if let Some(b) = candidate(s, &all, cluster, axis, base, em) {
                    out.push(b)
                }
            }
        }
    }
    out
}
