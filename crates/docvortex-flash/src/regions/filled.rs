//! 表格填充矩形有两种独立证据，分别为紧贴拼接的矩形及公用背景内的多行完整填充。
use super::*;
/// 查找共边的矩形簇，按原始路径次序分配已有成员。
fn groups(boxes: &[Box4], t: f64) -> Vec<Vec<usize>> {
    let mut pending = (0..boxes.len()).collect::<BTreeSet<_>>();
    let mut groups = vec![];
    while let Some(seed) = pending.pop_first() {
        let mut members = vec![seed];
        let mut k = 0;
        while k < members.len() {
            let b = boxes[members[k]];
            k += 1;
            pending.retain(|&j| {
                let v = boxes[j];
                let adjacent = (0..2).any(|a| {
                    (b[a] - v[a + 2]).abs().min((b[a + 2] - v[a]).abs()) <= t
                        && geo::axis_overlap(b, v, 1 - a, true) >= 0.8
                });
                if adjacent {
                    members.push(j)
                }
                !adjacent
            });
        }
        if members.len() >= 6 {
            groups.push(members)
        }
    }
    groups
}
/// 用内部规则线检验矩形簇，并将紧邻的短表头延伸至主网格。
fn tiled_grid(s: &Source, mut b: Box4, t: f64, n: usize) -> Option<Candidate> {
    let columns = s
        .drawings
        .iter()
        .filter(|r| {
            let x = geo::center(r.bbox)[0];
            r.orientation == Orientation::Vertical
                && x > b[0] + t
                && x < b[2] - t
                && geo::axis_overlap(r.bbox, b, 1, true) >= 0.75
        })
        .collect::<Vec<_>>();
    let rows = s
        .drawings
        .iter()
        .filter(|r| {
            let y = geo::center(r.bbox)[1];
            r.orientation == Orientation::Horizontal
                && y > b[1] + t
                && y < b[3] - t
                && geo::axis_overlap(r.bbox, b, 0, true) >= 0.8
        })
        .take(2)
        .count();
    if columns.is_empty() || rows < 2 {
        return None;
    }
    let bottom = columns.iter().map(|r| r.bbox[3]).reduce(f64::max)?;
    if bottom > b[3] && bottom - b[3] <= 0.3 * height(b) {
        b[3] = bottom
    }
    let mut members = BTreeSet::new();
    let mut above = vec![];
    for l in &s.lines {
        let x = union(l.chars.iter().filter_map(|c| c.tight_bbox.flatten())).unwrap_or(l.bbox);
        let [cx, cy] = geo::center(x);
        if !(b[0] - t..=b[2] + t).contains(&cx) {
            continue;
        }
        if (b[1]..=b[3] + t).contains(&cy) {
            members.insert(l.source_index);
        } else if b[1] > x[3]
            && b[1] - x[3] <= 1.5 * height(x).max(t)
            && l.text.chars().count() <= 16
        {
            above.push((l.source_index, x))
        }
    }
    let mut grid = vec![];
    if above.len() >= 2 {
        let slack = (2. * t).max(0.25 * median(above.iter().map(|(_, x)| height(*x)).collect()));
        let lo = above.iter().map(|(_, x)| x[1]).reduce(f64::min)?;
        let hi = above.iter().map(|(_, x)| x[1]).reduce(f64::max)?;
        if hi - lo <= slack {
            let top = b[1];
            b[1] = lo;
            members.extend(above.iter().map(|x| x.0));
            grid.push(Axis {
                bbox: [b[0], lo - t / 2., b[2], lo + t / 2.],
                width: t,
                orientation: Orientation::Horizontal,
            });
            let mut tracks = vec![b[0], b[2]];
            tracks.extend(columns.iter().map(|r| geo::center(r.bbox)[0]));
            tracks.sort_by(f64::total_cmp);
            tracks.dedup();
            grid.extend(tracks.into_iter().map(|x| Axis {
                bbox: [x - t / 2., lo, x + t / 2., top],
                width: t,
                orientation: Orientation::Vertical,
            }));
            grid.extend(
                s.drawings
                    .iter()
                    .filter(|r| geo::contains(expand(b, t), geo::center(r.bbox)))
                    .map(Axis::from),
            );
        }
    }
    Some(Candidate {
        line_indices: members,
        inferred_grid_authoritative: !grid.is_empty(),
        inferred_grid: grid,
        ..Candidate::horizontal(b, 130. + n as f64)
    })
}
/// 相邻两张表之间的短中文图题归属下表，前表退到最后一个正文格。
fn split_title(s: &Source, a: &mut Candidate, b: &mut Candidate, t: f64, em: f64) {
    static CAPTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\u{4e00}-\u{9fff}]{8,35}$").unwrap());
    if !(0.0..=2. * em).contains(&(b.bbox[1] - a.bbox[3])) {
        return;
    }
    let Some(c) = s
        .lines
        .iter()
        .rev()
        .filter(|l| {
            a.line_indices.contains(&l.source_index)
                && CAPTION.is_match(l.text.trim_matches(ucd::is_space))
                && (l.bbox[0] - a.bbox[0]).abs() <= em
                && width(l.bbox) < 0.6 * width(a.bbox)
                && a.bbox[3] - 2. * em <= l.bbox[1]
                && l.bbox[1] < b.bbox[1]
        })
        .max_by(|x, y| x.bbox[1].total_cmp(&y.bbox[1]))
    else {
        return;
    };
    let Some(bottom) = s
        .lines
        .iter()
        .filter(|l| a.line_indices.contains(&l.source_index) && l.bbox[1] < c.bbox[1])
        .map(|l| l.bbox[3])
        .reduce(f64::max)
    else {
        return;
    };
    a.bbox[3] = (bottom + t).min(c.bbox[1] - t);
    a.local_bbox = a.bbox;
    a.core_bbox = Some(a.bbox);
    a.line_indices.remove(&c.source_index);
    b.annotations.push(Annotation {
        kind: "caption".into(),
        bbox: c.bbox,
        line_indices: BTreeSet::from([c.source_index]),
        line_bboxes: BTreeMap::from([(c.source_index, c.bbox)]),
    })
}
/// 仅在 CJK 行高异常且有独立横竖轨时采用拼色单元格。
pub(crate) fn tiled(s: &Source, excluded: &[Box4]) -> Vec<Candidate> {
    if !s.inflated() {
        return vec![];
    }
    let [w, h] = s.size;
    let t = (w.min(h) * 0.001).max(0.5);
    let boxes = s
        .snap
        .paths
        .iter()
        .filter(|p| {
            p.form_depth == 0
                && p.fill_visible
                && p.rectangle_bboxes.len() == 1
                && p.segment_count == 5
                && width(p.bbox) >= 6. * t
                && height(p.bbox) >= 4. * t
                && geo::area(p.bbox) < 0.65 * w * h
                && !excluded
                    .iter()
                    .any(|&v| geo::overlap(p.bbox, v, true) >= 0.5)
        })
        .map(|p| p.bbox)
        .collect::<Vec<_>>();
    let mut out = groups(&boxes, t)
        .into_iter()
        .filter_map(|ids| tiled_grid(s, union(ids.iter().map(|&i| boxes[i]))?, t, ids.len()))
        .collect::<Vec<_>>();
    out.sort_by(Candidate::order);
    if out.len() >= 2 {
        let em = median(
            s.chars
                .iter()
                .filter(|c| cjk(c))
                .map(|c| width(c.bbox.0))
                .collect(),
        );
        for i in 1..out.len() {
            let (prior, current) = out.split_at_mut(i);
            split_title(s, &mut prior[i - 1], &mut current[0], t, em)
        }
    }
    out
}
/// 在候选外框内选择不被更大同宽矩形所包含的单元。
fn cells(boxes: &[Box4], b: Box4) -> Vec<Box4> {
    let (w, h) = (width(b), height(b));
    let (dx, dy) = (0.01 * w, 0.02 * h);
    let inside = |a: Box4, r: Box4| {
        a[0] >= r[0] - dx && a[1] >= r[1] - dy && a[2] <= r[2] + dx && a[3] <= r[3] + dy
    };
    let mut nested = boxes
        .iter()
        .copied()
        .filter(|&a| {
            a != b
                && inside(a, b)
                && geo::area(a) <= 0.8 * geo::area(b)
                && width(a) >= 0.1 * w
                && height(a) >= 0.06 * h
        })
        .collect::<Vec<_>>();
    nested.sort_by(|a, b| {
        geo::area(*b)
            .total_cmp(&geo::area(*a))
            .then_with(|| a[1].total_cmp(&b[1]))
            .then_with(|| a[0].total_cmp(&b[0]))
    });
    let mut out = vec![];
    for &a in &nested {
        if nested.iter().any(|&v| {
            a != v
                && inside(a, v)
                && geo::area(v) >= 1.08 * geo::area(a)
                && (width(a) - width(v)).abs() <= dx
        }) || out.iter().any(|&v| geo::overlap(a, v, true) >= 0.95)
        {
            continue;
        }
        out.push(a)
    }
    out.sort_by(by_position);
    out
}
/// 合并单元格横向区间并验证左右端点、总宽、最大列缝。
fn covers(band: &[Box4], b: Box4) -> bool {
    if band.len() < 2 {
        return false;
    }
    let mut spans = band.iter().map(|x| [x[0], x[2]]).collect::<Vec<_>>();
    spans.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let [mut x, mut r] = spans[0];
    let mut covered = 0.;
    let mut gap: f64 = 0.;
    for &[l, end] in &spans[1..] {
        if l <= r {
            r = r.max(end)
        } else {
            covered += r - x;
            gap = gap.max(l - r);
            x = l;
            r = end
        }
    }
    covered += r - x;
    let w = width(b);
    covered >= 0.9 * w
        && gap <= 0.01 * w
        && (spans[0][0] - b[0]).abs() <= 0.02 * w
        && (r - b[2]).abs() <= 0.02 * w
}
/// 按上下边缘将嵌套填充单元排列成行，至少四个完整行带才能证明是表格。
pub(crate) fn nested(paths: &[PdfPathInfo], [w, h]: Size, excluded: &[Box4]) -> Vec<Candidate> {
    if w * h <= 0. {
        return vec![];
    }
    let rects = paths
        .iter()
        .filter(|p| {
            p.form_depth == 0 && p.fill_visible && p.segment_count == 5 && geo::area(p.bbox) > 0.
        })
        .map(|p| p.bbox)
        .collect::<Vec<_>>();
    let mut evidence = vec![];
    for &b in &rects {
        let a = geo::area(b);
        if !(0.005..=0.25).contains(&(a / (w * h)))
            || width(b) < 0.12 * w
            || height(b) < 0.03 * h
            || excluded.iter().any(|&v| geo::overlap(b, v, true) >= 0.5)
        {
            continue;
        }
        let mut bands = Vec::<Vec<Box4>>::new();
        let t = 0.02 * height(b);
        for c in cells(&rects, b) {
            if let Some(group) = bands
                .iter_mut()
                .find(|v| (c[1] - v[0][1]).abs() <= t && (c[3] - v[0][3]).abs() <= t)
            {
                group.push(c)
            } else {
                bands.push(vec![c])
            }
        }
        let mut bands = bands
            .iter()
            .filter(|v| covers(v, b))
            .filter_map(|v| geo::union(v))
            .collect::<Vec<_>>();
        if bands.len() < 4 {
            continue;
        }
        bands.sort_by(by_position);
        let coverage = bands.iter().map(|&v| height(v)).sum::<f64>() / height(b);
        if coverage < 0.75
            || bands
                .windows(2)
                .any(|p| p[1][1] - p[0][3] > 0.05 * height(b))
        {
            continue;
        }
        evidence.push((
            (bands.len(), coverage, a),
            Candidate::horizontal(b, 100. + bands.len() as f64 + coverage),
        ))
    }
    evidence.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    let mut out = Vec::<Candidate>::new();
    for (_, c) in evidence {
        if !out
            .iter()
            .any(|v| geo::overlap(c.bbox, v.bbox, true) >= 0.9)
        {
            out.push(c)
        }
    }
    out.sort_by(Candidate::order);
    out
}
