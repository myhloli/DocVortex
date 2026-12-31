//! 共线细分段的端点可以补出缺失的内部竖边，但需多个单元内字形同时支持。
use super::*;
/// 将相邻线段接缝吸附到最近的实际单元下边，按局部横坐标排列。
fn seams(r: Region, c: &Candidate, em: f64, tol: f64) -> HashMap<u64, Vec<f64>> {
    let edges = unique(c.cells.iter().map(|v| v.bbox[3]));
    let halo = (0.25 * em).clamp(1., 3.);
    let mut lines = HashMap::<u64, Vec<(f64, f64)>>::new();
    for v in &r.page.rectangles {
        if v.segment_count != 2 || !v.stroke_visible {
            continue;
        }
        let Some(b) = r.local(v.bbox, halo) else {
            continue;
        };
        if width(b) < em || height(b) > tol {
            continue;
        }
        let y = geo::center(b)[1];
        let i = edges.partition_point(|&x| x < y);
        let Some(&edge) = edges[i.saturating_sub(1)..(i + 1).min(edges.len())]
            .iter()
            .min_by(|a, b| (*a - y).abs().total_cmp(&(*b - y).abs()))
        else {
            continue;
        };
        if (edge - y).abs() <= halo {
            lines.entry(edge.to_bits()).or_default().push((b[0], b[2]))
        }
    }
    lines
        .into_iter()
        .map(|(k, mut segments)| {
            segments.sort_by(|a, b| a.partial_cmp(b).unwrap());
            segments.dedup();
            let cuts = segments
                .windows(2)
                .filter_map(|p| ((p[0].1 - p[1].0).abs() <= tol).then_some((p[0].1 + p[1].0) / 2.))
                .collect();
            (k, cuts)
        })
        .collect()
}
/// 至少两个单元各自含多列，所有分界都必须位于字形之外并有足够的列间距。
fn supports(
    group: &[(&Cell, Vec<f64>)],
    cuts: &[f64],
    glyphs: &HashMap<usize, &Glyph>,
    min: f64,
) -> bool {
    let mut used = HashSet::new();
    let mut multiple = 0;
    for (c, _) in group {
        let mut boxes = c
            .source_char_indices
            .iter()
            .filter_map(|id| glyphs.get(id).map(|g| (g.bbox[0], g.bbox[2])))
            .collect::<Vec<_>>();
        boxes.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut occupied = HashSet::new();
        let mut last = c.bbox[0];
        for (l, r) in boxes {
            let slot = cuts.partition_point(|&x| x <= l);
            if slot != cuts.partition_point(|&x| x < r)
                || !occupied.is_empty() && !occupied.contains(&slot) && l - last < min
            {
                return false;
            }
            occupied.insert(slot);
            last = last.max(r)
        }
        multiple += usize::from(occupied.len() >= 2);
        used.extend(occupied)
    }
    multiple >= 2 && used.len() == cuts.len() + 1
}
/// 对同列的重复接缝细分，未分割的原单元通过增加跨度保持逻辑归属。
pub(super) fn refine(r: Region, t: &Text, c: &Candidate) -> Option<Candidate> {
    if r.page.rectangles.is_empty() || c.rows < 2 || c.text_capture < 1. {
        return None;
    }
    let em = t.median_glyph_height;
    let tol = (0.08 * em).clamp(0.5, 2.5);
    let seams = seams(r, c, em, tol);
    let mut groups = BTreeMap::<usize, Vec<_>>::new();
    for cell in &c.cells {
        if cell.colspan != 1 {
            continue;
        }
        let [l, _, right, b] = cell.bbox;
        let Some(cuts) = seams.get(&b.to_bits()) else {
            continue;
        };
        let cuts = cuts
            .iter()
            .copied()
            .filter(|&p| l + em < p && p < right - em)
            .collect::<Vec<_>>();
        if !cuts.is_empty() {
            groups.entry(cell.col).or_default().push((cell, cuts))
        }
    }
    if groups.is_empty() {
        return None;
    }
    let glyphs = t
        .glyphs
        .iter()
        .map(|g| (g.source_index, g))
        .collect::<HashMap<_, _>>();
    if glyphs.len() != t.glyphs.len() {
        return None;
    }
    let mut splits = HashMap::new();
    let mut widths = vec![1; c.cols];
    for (&col, g) in &groups {
        let cuts = &g[0].1;
        if g.len() < 2
            || g.iter().any(|(_, v)| {
                v.len() != cuts.len() || cuts.iter().zip(v).any(|(a, b)| (a - b).abs() > tol)
            })
        {
            continue;
        }
        if supports(g, cuts, &glyphs, t.median_glyph_width) {
            widths[col] += cuts.len();
            for (cell, _) in g {
                splits.insert((cell.row, col), cuts.as_slice());
            }
        }
    }
    let cols = widths.iter().sum();
    if splits.is_empty() || cols >= MAX_TRACKS || c.rows * cols > MAX_CELLS {
        return None;
    }
    let mut starts = vec![0];
    for w in widths {
        starts.push(starts.last()? + w)
    }
    let mut specs = vec![];
    let mut parents = vec![];
    for (i, v) in c.cells.iter().enumerate() {
        let [l, a, u, b] = v.bbox;
        let cuts = splits.get(&(v.row, v.col)).copied().unwrap_or_default();
        let col = starts[v.col];
        let span = if cuts.is_empty() {
            starts[v.col + v.colspan] - col
        } else {
            1
        };
        let mut left = l;
        for (j, right) in cuts.iter().copied().chain([u]).enumerate() {
            specs.push(Spec::new(
                v.row,
                col + j,
                v.rowspan,
                span,
                [left, a, right, b],
            ));
            parents.push(i);
            left = right
        }
    }
    let mut grid = c.refine(c.rows, cols, specs);
    grid.issues.push("evidence=repeated_column_seams".into());
    let new = grid.build(t)?;
    let owners = new.owners(|i, _| parents[i]);
    (new.text_capture == 1. && owners == c.owners(|i, _| i) && owners.len() == glyphs.len())
        .then_some(new)
}
