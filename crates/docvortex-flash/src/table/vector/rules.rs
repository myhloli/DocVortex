//! 表线和矩形的边界证据。每个规范坐标保留原线段，按候选所需的实际区间计算覆盖率。
use super::*;
/// 排除靠近边缘、没有格内字形支撑的短装饰线。
fn decorations(r: Region, t: &Text) -> HashSet<usize> {
    let [w, h] = r.size();
    let tol = 0.5_f64.max(0.08 * t.median_glyph_height);
    let vertical = r
        .page
        .drawing_lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            let b = r.local(l.bbox, 0.)?;
            (height(b) > width(b)).then_some((i, geo::center(b)[0], (b[1], b[3])))
        })
        .collect::<Vec<_>>();
    let mut removed = HashSet::new();
    for &(id, x, _) in &vertical {
        let distance = x.min(w - x);
        if distance <= tol || distance >= (0.05 * w).min(2. * t.median_glyph_height) {
            continue;
        }
        let parts = vertical
            .iter()
            .filter(|(_, p, _)| (*p - x).abs() <= tol)
            .map(|v| v.2)
            .collect::<Vec<_>>();
        if kernel::coverage(&parts, 0., h) >= 0.3 {
            continue;
        }
        let outside = t.glyphs.iter().any(|g| {
            let center = geo::center(g.bbox)[0];
            if x < w / 2. { center < x } else { center > x }
        });
        let cuts = t.glyphs.iter().any(|g| {
            let b = g.bbox;
            b[0] + tol < x
                && x < b[2] - tol
                && parts.iter().all(|&(a, z)| b[3] < a - tol || b[1] > z + tol)
        });
        if !outside || cuts {
            removed.insert(id);
        }
    }
    removed
}
/// 按方向抽取表内可见边段，矩形背景必须有足够小的面积占比。
fn fragments(r: Region, snap: f64, halo: f64, lines: bool, skip: &HashSet<usize>) -> Vec<Rule> {
    let mut parts = Vec::new();
    if lines {
        for (i, l) in r.page.drawing_lines.iter().enumerate() {
            if skip.contains(&i) {
                continue;
            }
            let Some(b) = geo::normalize(Some(l.bbox), false).and_then(|b| r.local(b, halo)) else {
                continue;
            };
            if width(b).max(height(b)) < (2. * snap).max(1.) {
                continue;
            }
            if width(b) >= height(b) {
                parts.push((H, geo::center(b)[1], b[0], b[2]))
            } else {
                parts.push((V, geo::center(b)[0], b[1], b[3]))
            }
        }
    } else {
        for rect in &r.page.rectangles {
            if rect.segment_count != 5 || !(rect.fill_visible || rect.stroke_visible) {
                continue;
            }
            let Some(b) = geo::normalize(Some(rect.bbox), false).and_then(|b| r.local(b, 0.))
            else {
                continue;
            };
            if width(b) <= snap || height(b) <= snap || geo::area(b) / geo::area(r.bbox) >= 0.85 {
                continue;
            }
            let [x, y, u, v] = b;
            parts.extend([(H, y, x, u), (H, v, x, u), (V, x, y, v), (V, u, y, v)])
        }
    }
    parts
}
/// 长线端点重复出现或贴近表格外侧时，可补出缺失的垂直分界。
fn endpoints(rules: &[Rule], extent: f64, snap: f64) -> Vec<f64> {
    let max = rules.iter().map(|r| r.3 - r.2).fold(0., f64::max);
    let long = rules
        .iter()
        .filter(|r| r.3 - r.2 >= 0.8 * max)
        .collect::<Vec<_>>();
    let support = 2.max(long.len().div_ceil(2));
    cluster(long.iter().flat_map(|r| [r.2, r.3]), snap)
        .into_iter()
        .filter(|&x| {
            x <= 2. * snap
                || extent - x <= 2. * snap
                || long
                    .iter()
                    .filter(|r| (r.2 - x).abs().min((r.3 - x).abs()) <= snap)
                    .count()
                    >= support
        })
        .collect()
}
/// 只有覆盖整表或连接一整列的线才能在保守假设下新建横向轨道。
fn prune(rules: &[Rule], xs: &[f64], w: f64, snap: f64) -> (Vec<Rule>, Vec<f64>) {
    if xs.len() < 2 {
        return (rules.to_vec(), vec![]);
    }
    let (keep, removed): (Vec<_>, Vec<_>) = cluster(rules.iter().map(|r| r.1), snap)
        .into_iter()
        .partition(|&y| {
            let intervals = rules
                .iter()
                .filter(|r| (r.1 - y).abs() <= snap)
                .map(|r| (r.2, r.3))
                .collect::<Vec<_>>();
            let touches = |x: f64| {
                intervals
                    .iter()
                    .any(|&(a, b)| a <= x + snap && b >= x - snap)
            };
            kernel::coverage(&intervals, 0., w) >= COVER
                || xs.windows(2).any(|p| {
                    kernel::coverage(&intervals, p[0], p[1]) >= COVER
                        && touches(p[0])
                        && touches(p[1])
                })
        });
    (
        rules
            .iter()
            .filter(|r| keep.iter().any(|&y| (r.1 - y).abs() <= snap))
            .copied()
            .collect(),
        removed,
    )
}
#[derive(Default, Clone)]
pub(super) struct Inferred {
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub removed: Vec<f64>,
}
/// 竖线和横线的长边端点相互补足，不让再推断的假设循环增强。
pub(super) fn infer(rules: &[Rule], snap: f64, [w, h]: Size, supported: bool) -> Inferred {
    let (horizontal, vertical): (Vec<_>, Vec<_>) = rules.iter().copied().partition(|r| r.0 == H);
    let x = cluster(
        vertical
            .iter()
            .map(|r| r.1)
            .chain(endpoints(&horizontal, w, snap)),
        snap,
    );
    let (horizontal, removed) = if supported {
        prune(&horizontal, &x, w, snap)
    } else {
        (horizontal, vec![])
    };
    let y = cluster(
        horizontal
            .iter()
            .map(|r| r.1)
            .chain(endpoints(&vertical, h, snap)),
        snap,
    );
    Inferred { x, y, removed }
}
/// 仅当每列的上下底色在同一处交接，且下方同时有单行格与跨行格时补出唯一分界。
pub(super) fn fill_boundary(r: Region, text: &Text, grid: &Inferred, snap: f64) -> Option<f64> {
    let (xs, ys) = (&grid.x, &grid.y);
    let cols = xs.len().saturating_sub(1);
    if cols < 2 || ys.len() < 3 || r.page.rectangles.len() < 2 * cols {
        return None;
    }
    let em = text.median_glyph_height;
    let mut bottoms = vec![Vec::new(); cols];
    let mut starts = vec![Vec::new(); cols];
    for rect in &r.page.rectangles {
        if !rect.fill_visible || rect.segment_count != 5 {
            continue;
        }
        let Some([left, top, right, bottom]) = r.local(rect.bbox, 0.) else {
            continue;
        };
        let col = xs.partition_point(|x| *x < left - snap);
        if col >= cols
            || (xs[col] - left).abs() > snap
            || (xs[col + 1] - right).abs() > snap
            || bottom - top < em
        {
            continue;
        }
        bottoms[col].push(bottom);
        // 下方色块必须终止在已有的行底，排除文字局部底纹。
        let end = ys.partition_point(|y| *y < bottom - snap);
        if end < ys.len() && (ys[end] - bottom).abs() <= snap {
            starts[col].push((top, end));
        }
    }
    let candidates = starts
        .iter()
        .min_by_key(|col| col.len())?
        .iter()
        .filter_map(|&(y, _)| {
            let row = ys.partition_point(|p| *p < y);
            if row == 0 || row >= ys.len() - 1 || (y - ys[row - 1]).min(ys[row] - y) < em {
                return None;
            }
            let mut single = false;
            let mut spanning = false;
            for (above, below) in bottoms.iter().zip(&starts) {
                if !above.iter().any(|b| (b - y).abs() <= snap) {
                    return None;
                }
                let end = below
                    .iter()
                    .filter_map(|&(top, end)| ((top - y).abs() <= snap).then_some(end))
                    .max()?;
                if end < row {
                    return None;
                }
                single |= end == row;
                spanning |= end > row;
            }
            (single && spanning && !text.glyphs.iter().any(|g| g.bbox[1] < y && y < g.bbox[3]))
                .then_some(y)
        });
    match cluster(candidates, snap).as_slice() {
        [boundary] => Some(*boundary),
        _ => None,
    }
}

#[derive(Clone)]
pub(super) struct Evidence {
    pub count: usize,
    pub rules: Vec<Rule>,
    pub inferred: Inferred,
    pub snap: f64,
    pub halo: f64,
    pub narrow: f64,
    pub exact_ys: usize,
    pub lines: bool,
    pub size: Size,
}
/// 同表的原始与保守网格复用裁剪、连接和初始推断，边界扩张只用于可能的单列或单行。
pub(super) fn prepare(r: Region, t: &Text, lines: bool) -> Option<Evidence> {
    let size = r.size();
    let em = t.median_glyph_height;
    let snap = (0.08 * em).clamp(0.5, 2.5);
    let join = (0.4 * em).clamp(2., 8.);
    let skip = if lines {
        decorations(r, t)
    } else {
        HashSet::new()
    };
    let line_widths = r
        .page
        .drawing_lines
        .iter()
        .enumerate()
        .filter(|(i, l)| !skip.contains(i) && l.width > 0.)
        .map(|(_, l)| l.width)
        .collect();
    let narrow = (0.75 * em).max(3. * median(line_widths));
    let build = |halo: f64| {
        let parts = fragments(r, snap, halo, lines, &skip);
        let count = parts.len();
        if halo == 0. && !(1..=MAX_PRIMITIVES).contains(&count) {
            return None;
        }
        let coords = [H, V]
            .map(|o| {
                (
                    o,
                    cluster(parts.iter().filter(|r| r.0 == o).map(|r| r.1), snap),
                )
            })
            .to_vec();
        let rules = kernel::merge_rules(parts, coords, snap, join)?;
        let inferred = infer(&rules, snap, size, false);
        Some(Evidence {
            count,
            rules,
            exact_ys: inferred.y.len(),
            inferred,
            snap,
            halo,
            narrow,
            lines,
            size,
        })
    };
    let exact = build(0.)?;
    let (x, y) = (&exact.inferred.x, &exact.inferred.y);
    let halo = (0.25 * em).clamp(1., 3.);
    let col = y.len() >= 3
        && x.len() >= 2
        && size[0] > 0.
        && x.iter()
            .all(|p| p.abs().min((size[0] - p).abs()) <= (3. * halo).max(2.));
    if lines
        && (col || y.len() == 2 || y.len() == 3 && y.windows(2).any(|p| p[1] - p[0] <= 0.75 * em))
    {
        let mut extra = build(halo)?;
        extra.exact_ys = y.len();
        Some(extra)
    } else {
        Some(exact)
    }
}
