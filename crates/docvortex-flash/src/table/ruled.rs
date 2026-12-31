//! 无竖线、行内多基线交错的表格，以真实横带和跨行重复留白恢复完整网格。
use super::*;
/// 找到多行共同支持的整列留白，排除仅达到正文词间距的间隙。
pub(super) fn corridors(t: &Text, w: f64, units: &[Vec<&Row>]) -> Vec<(f64, f64)> {
    let support = 3.max((3 * units.len()).div_ceil(5));
    if units.len() < support || t.glyphs.is_empty() {
        return vec![];
    }
    let em = t.median_glyph_height;
    let index = t.index();
    let mut spaces = vec![];
    let mut edges = vec![];
    let intervals = |g: &Glyph| (g.bbox[0], g.bbox[2]);
    for row in &t.rows {
        let mut boxes = row
            .glyph_ids
            .iter()
            .map(|id| intervals(index[id]))
            .collect::<Vec<_>>();
        boxes.sort_by(|a, b| a.partial_cmp(b).unwrap());
        spaces.extend(
            boxes
                .windows(2)
                .map(|p| p[1].0 - p[0].1)
                .filter(|&g| g > (0.2 * em).max(0.6) && g <= 0.5 * em),
        );
        let (starts, mut ends): (Vec<_>, Vec<_>) = boxes.into_iter().unzip();
        ends.sort_by(f64::total_cmp);
        edges.push((starts, ends))
    }
    let space = if spaces.is_empty() {
        0.28 * em
    } else {
        median(spaces)
    };
    let min_width = (0.55 * em).max(t.median_glyph_width).max(2. * space);
    let row_gap = (0.65 * em).max(1.2 * t.median_glyph_width).max(2.3 * space);
    let extents = units
        .iter()
        .filter(|v| !v.is_empty())
        .map(|u| union(u.iter().map(|r| r.bbox)))
        .collect::<Vec<_>>();
    let mut boxes = t.glyphs.iter().map(intervals).collect::<Vec<_>>();
    boxes.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut left = boxes[0].1;
    let mut spans = vec![];
    for &(right, end) in &boxes[1..] {
        if 0. < left
            && left < right
            && right < w
            && right - left >= min_width
            && extents
                .iter()
                .filter(|b| b[0] < left && b[2] > right)
                .count()
                >= support
            && edges.iter().all(|(starts, ends)| {
                let i = starts.partition_point(|&x| x < right);
                let j = ends.partition_point(|&x| x <= left);
                j == 0 || i == starts.len() || starts[i] - ends[j - 1] >= row_gap
            })
        {
            spans.push((left, right))
        }
        left = left.max(end)
    }
    spans
}
/// 同一带内，行框纵向重叠且所占列互斥才视为错落排版。
pub(super) fn interleave(a: &Row, b: &Row, occ: &[HashSet<usize>], em: f64) -> bool {
    a.bbox[3].min(b.bbox[3]) - a.bbox[1].max(b.bbox[1]) >= 0.2 * em
        && occ[a.row_index].is_disjoint(&occ[b.row_index])
}
/// 从首行沿交错关系扩展，必须能连通带内全部视觉行。
fn connected(band: &[&Row], occ: &[HashSet<usize>], em: f64) -> bool {
    let mut stack = vec![band[0]];
    let mut left = band[1..].to_vec();
    while let Some(a) = stack.pop() {
        left.retain(|&b| {
            if interleave(a, b, occ, em) {
                stack.push(b);
                false
            } else {
                true
            }
        });
    }
    left.is_empty()
}
/// 收集贯穿表格的边界，首尾允许独立表头和被裁掉的末行底边。
fn edges(r: Region, t: &Text) -> Option<(Vec<f64>, usize, bool)> {
    let [w, h] = r.size();
    let em = t.median_glyph_height;
    let tol = (0.12 * em).max(0.6);
    let rules = r.rules();
    if rules
        .iter()
        .any(|l| l.vertical && tol < l.pos && l.pos < w - tol)
    {
        return None;
    }
    let mut rails = clusters(
        rules
            .iter()
            .filter(|l| !l.vertical && l.length() >= 0.9 * w)
            .map(|l| l.pos),
        tol,
    )
    .into_iter()
    .map(|v| v.0)
    .collect::<Vec<_>>();
    if rails.len() < 3
        || rules.iter().any(|l| {
            !l.vertical && l.length() < 0.9 * w && rails.iter().all(|p| (p - l.pos).abs() > tol)
        })
    {
        return None;
    }
    let outer = em.max(3.);
    let bottom = *rails.last()?;
    let mut trailing = false;
    let mut headers = 0;
    for row in &t.rows {
        let y = geo::center(row.bbox)[1];
        if y > bottom {
            if row.bbox[1] < bottom - 0.5 {
                return None;
            }
            trailing = true
        }
        if y < rails[0] {
            headers += 1;
            if headers > 2 || row.bbox[3] > rails[0] + 0.5 {
                return None;
            }
        }
    }
    if !trailing {
        if (h - bottom).abs() > outer {
            return None;
        }
        rails.pop();
    }
    if headers == 0 {
        if rails[0].abs() > outer {
            return None;
        }
        rails.remove(0);
    }
    rails.insert(0, 0.);
    rails.push(h);
    let start = usize::from(headers > 0);
    (rails.len() >= 4 + start).then_some((rails, start, trailing))
}
/// 根据行带高度、持续列缝和跨行字形相互验证，完整格网不得重复或遗漏任一来源。
pub(super) fn build(r: Region, t: &Text, d: &mut Value) -> Option<Candidate> {
    *d = json!({"source":"sparse_multiline","evidence":"ruled_interleaved_bands","first_rejection_gate":"physical_bands"});
    let w = r.size()[0];
    let (ys, start, clipped) = edges(r, t)?;
    let em = t.median_glyph_height;
    let mut bands = vec![vec![]; ys.len() - 1];
    for row in &t.rows {
        let y = geo::center(row.bbox)[1];
        if y < ys[0] || y >= *ys.last()? || height(row.bbox) > 3. * em {
            return None;
        }
        bands[ys.partition_point(|&v| v <= y) - 1].push(row);
    }
    if bands.iter().any(Vec::is_empty) {
        return None;
    }
    for g in &t.glyphs {
        let i = 1 + ys[1..].partition_point(|&v| v <= g.bbox[1] + 0.15 * em);
        if i < ys.len() - 1 && ys[i] < g.bbox[3] - 0.15 * em {
            return None;
        }
    }
    let body = &bands[start..];
    let first = start + usize::from(start == 0 && body[0].len() == 1);
    let heights = ys[first..]
        .windows(2)
        .map(|p| p[1] - p[0])
        .collect::<Vec<_>>();
    if heights.is_empty() || maximum(&heights) > 3. * minimum(&heights) {
        return None;
    }
    if clipped {
        let (last, bounded) = heights.split_last()?;
        if bounded.is_empty() {
            return None;
        }
        let mid = median(bounded.to_vec());
        if !(0.5 * mid..=1.6 * mid).contains(last) {
            return None;
        }
    }
    d["first_rejection_gate"] = json!("column_corridors");
    let gaps = corridors(t, w, body);
    let cols = gaps.len() + 1;
    if !(3..=20).contains(&cols) {
        return None;
    }
    let mut x = vec![0.];
    x.extend(gaps.iter().map(|(l, r)| (l + r) / 2.));
    x.push(w);
    let mut occ = vec![HashSet::new(); t.rows.len()];
    for g in &t.glyphs {
        occ[g.visual_row].insert(x[1..cols].partition_point(|&p| p <= geo::center(g.bbox)[0]));
    }
    let occupied = bands
        .iter()
        .map(|band| {
            band.iter()
                .flat_map(|r| occ[r.row_index].iter().copied())
                .collect::<HashSet<_>>()
        })
        .collect::<Vec<_>>();
    let support = 3.max((3 * body.len()).div_ceil(5));
    if (0..cols).any(|c| occupied[start..].iter().filter(|v| v.contains(&c)).count() < support)
        || start > 0 && occupied[0].len() < 3.max((4 * cols).div_ceil(5))
    {
        return None;
    }
    d["first_rejection_gate"] = json!("interleaved_records");
    if body.iter().filter(|v| v.len() >= 2).count() < support
        || !body.iter().all(|v| connected(v, &occ, em))
    {
        return None;
    }
    let mut grid = Grid::new("sparse_multiline", bands.len(), cols, atomic(&x, &ys));
    grid.issues = vec![
        "evidence=ruled_interleaved_bands".into(),
        format!("corridors={}", gaps.len()),
    ];
    grid.use_grid_index = true;
    d["first_rejection_gate"] = json!("verified_integrity");
    let c = checked(&grid, t, d).ok()?;
    if !integrity(&c, d) || !complete(&c, t) {
        return None;
    }
    d["first_rejection_gate"] = Value::Null;
    d["corridors"] = json!(gaps);
    d["grid"] = json!({"rows":bands.len(),"cols":cols});
    Some(c)
}
