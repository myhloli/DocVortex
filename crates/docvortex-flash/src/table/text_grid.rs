//! 少线表、无线表和键值对共用重复列锚、续行与跨列表头判断。
use super::*;
const SUPPORT: f64 = 0.6;
/// 重复出现的最大词元数作为列数，极短表允许只出现一次。
fn target(t: &Text) -> Option<usize> {
    let mut counts = BTreeMap::<usize, usize>::new();
    for n in t.rows.iter().map(|r| r.tokens.len()).filter(|n| *n >= 2) {
        *counts.entry(n).or_default() += 1
    }
    counts
        .iter()
        .rev()
        .find(|(_, n)| **n >= 2)
        .or_else(|| counts.last_key_value().filter(|_| t.rows.len() <= 3))
        .map(|(&k, _)| k)
}
/// 由密集行的词元缝隙中点建立列锚，同时检查后续行是否切字。
fn anchors(t: &Text, w: f64, cols: usize) -> Option<(Vec<f64>, f64, f64)> {
    let rows = t
        .rows
        .iter()
        .filter(|r| r.tokens.len() == cols)
        .collect::<Vec<_>>();
    if rows.is_empty() || rows.len() < 2 && t.rows.len() > 3 {
        return None;
    }
    let mut x = vec![0.];
    let mut gaps = Vec::new();
    let min = (0.15 * t.median_glyph_height).max(1.);
    for i in 1..cols {
        let mut valid = 0;
        let points = rows
            .iter()
            .map(|r| {
                let (a, b) = (r.tokens[i - 1].bbox[2], r.tokens[i].bbox[0]);
                valid += usize::from(b - a >= min);
                (a + b) / 2.
            })
            .collect();
        let ratio = valid as f64 / rows.len() as f64;
        if ratio < SUPPORT {
            return None;
        }
        gaps.push(ratio);
        x.push(median(points));
    }
    x.push(w);
    if !increasing(&x) {
        return None;
    }
    let margin = (0.08 * t.median_glyph_height).max(0.5);
    let first = rows.iter().map(|r| r.row_index).min()?;
    let mut seen = vec![HashSet::new(); cols];
    let (mut aligned, mut total) = (0_usize, 0_usize);
    for r in &t.rows {
        let mut last = 0;
        for token in &r.tokens {
            let b = token.bbox;
            if r.row_index >= first
                && x[1..cols]
                    .iter()
                    .any(|&p| b[0] + margin < p && p < b[2] - margin)
            {
                return None;
            }
            total += 1;
            if let Some(c) = locate(&x, geo::center(b)[0]).filter(|&c| c >= last) {
                seen[c].insert(r.row_index);
                aligned += 1;
                last = c
            }
        }
    }
    let support =
        grid::sum(seen.iter().map(|s| s.len() as f64 / t.rows.len() as f64)) / cols as f64;
    (support >= SUPPORT).then(|| {
        (
            x,
            support,
            (aligned as f64 / total.max(1) as f64).min(support_mean(&gaps)),
        )
    })
}
/// 每行词元的中心必须自左至右稳定落入列带。
fn columns(row: &Row, x: &[f64]) -> Option<Vec<usize>> {
    let mut v = vec![];
    for token in &row.tokens {
        let col = locate(x, geo::center(token.bbox)[0])?;
        if v.last().is_some_and(|&prev| col < prev) {
            return None;
        }
        v.push(col)
    }
    v.dedup();
    Some(v)
}
/// 邻行占用列构成严格子集且没有横线阻断时合并，重复满行视为歧义。
fn logical(r: Region, t: &Text, x: &[f64], d: &mut Value) -> Choice<Vec<Row>> {
    let dense = 2.max(((x.len() - 1) * 3).div_ceil(5));
    let gap = (0.4 * t.median_glyph_height).max(0.75);
    let rules = r
        .drawing_boxes()
        .filter(|&b| width(b) >= 0.6 * r.size()[0] && width(b) >= 4. * height(b).max(0.1))
        .map(|b| geo::center(b)[1])
        .collect::<Vec<_>>();
    let mut groups: Vec<Vec<&Row>> = vec![];
    let mut prior = HashSet::new();
    let mut ambiguous = vec![];
    let mut merges = vec![];
    for row in &t.rows {
        let cols = columns(row, x)
            .unwrap_or_default()
            .into_iter()
            .collect::<HashSet<_>>();
        if let Some(group) = groups.last_mut() {
            let prev = group.last().unwrap();
            let (a, b) = (prev.bbox[3], row.bbox[1]);
            let pair = (prev.row_index, row.row_index);
            if b - a <= gap && !rules.iter().any(|&v| a <= v && v <= b) {
                if cols == prior && cols.len() >= dense {
                    ambiguous.push(pair)
                }
                if !cols.is_empty() && cols.len() < prior.len() && cols.is_subset(&prior) {
                    group.push(row);
                    merges.push(pair);
                    continue;
                }
            }
        }
        groups.push(vec![row]);
        prior = cols;
    }
    d["logical_rows"] = json!(groups.len());
    d["dense_row_ambiguities"] = json!(ambiguous);
    d["subset_continuation_merges"] = json!(merges);
    if !ambiguous.is_empty() {
        return Err("dense_row_ambiguity");
    }
    Ok(groups
        .into_iter()
        .enumerate()
        .map(|(row_index, g)| {
            let mut tokens = g
                .iter()
                .flat_map(|r| r.tokens.iter().cloned())
                .collect::<Vec<_>>();
            tokens.sort_by(token_order);
            Row {
                row_index,
                bbox: union(g.iter().map(|r| r.bbox)),
                tokens,
                glyph_ids: g.iter().flat_map(|r| r.glyph_ids.iter().copied()).collect(),
            }
        })
        .collect())
}
/// 子列只能归入相邻且中心一致的表头，每个表头必须拥有连续的子列。
fn header(row: &Row, next: &Row, x: &[f64]) -> Option<Vec<(usize, usize)>> {
    if row.tokens.len() < 2 {
        let b = row.tokens.first()?.bbox;
        if width(b) <= 0. {
            return None;
        }
        let cols = x
            .windows(2)
            .enumerate()
            .filter_map(|(i, p)| {
                (((b[2].min(p[1]) - b[0].max(p[0])).max(0.) / width(b)) >= 0.2).then_some(i)
            })
            .collect::<Vec<_>>();
        return (cols.len() >= 2 && cols[cols.len() - 1] + 1 - cols[0] == cols.len())
            .then(|| vec![(cols[0], cols[cols.len() - 1] + 1)]);
    }
    let child = columns(next, x)?;
    if child.len() < row.tokens.len() {
        return None;
    }
    let centers = row
        .tokens
        .iter()
        .map(|v| geo::center(v.bbox)[0])
        .collect::<Vec<_>>();
    let gaps = centers
        .windows(2)
        .map(|p| p[1] - p[0])
        .filter(|&v| v > 0.)
        .collect::<Vec<_>>();
    let limit = if gaps.is_empty() {
        f64::INFINITY
    } else {
        1.5 * median(gaps)
    };
    let mut groups = vec![vec![]; centers.len()];
    for c in child {
        let center = (x[c] + x[c + 1]) / 2.;
        let i = (0..centers.len()).min_by(|&i, &j| {
            (center - centers[i])
                .abs()
                .total_cmp(&(center - centers[j]).abs())
        })?;
        if (center - centers[i]).abs() <= limit {
            groups[i].push(c)
        }
    }
    groups
        .iter()
        .zip(centers)
        .map(|(g, p)| {
            let (a, b) = (*g.first()?, g.last()? + 1);
            (g.len() == b - a && x[a] <= p && p <= x[b]).then_some((a, b))
        })
        .collect()
}
/// 宽横线或交替底纹支持较短的少线表，数量达到三条时饱和。
fn evidence(r: Region, t: &Text) -> f64 {
    let [w, h] = r.size();
    let em = t.median_glyph_height;
    let lines = r
        .drawing_boxes()
        .filter(|&b| width(b) >= 0.5 * w && width(b) >= 4. * height(b))
        .count();
    let stripes = r
        .page
        .rectangles
        .iter()
        .filter(|v| v.segment_count == 5 && v.fill_visible)
        .filter_map(|v| geo::normalize(Some(v.bbox), false).and_then(|b| r.local(b, 0.)))
        .filter(|&b| {
            width(b) >= 0.6 * w && 0.3 * em <= height(b) && height(b) <= (3. * em).min(0.5 * h)
        })
        .count();
    ((lines + stripes) as f64 / 3.).min(1.)
}
/// 只有表头能由当前列完整表达且所有词元保持完整时才产出结构。
fn aligned(r: Region, t: &Text, source: &str, physical: f64, d: &mut Value) -> Choice<Candidate> {
    let cols = target(t).ok_or("column_count")?;
    if source == "text_grid" && cols < 3 || source == "key_value" && cols != 2 {
        return Err("column_count");
    }
    if source != "sparse_grid" && t.rows.len() < 3 {
        return Err("row_count");
    }
    let [w, h] = r.size();
    let (x, anchor, alignment) = anchors(t, w, cols).ok_or("column_tracks")?;
    let rows = logical(r, t, &x, d)?;
    let mut y = vec![0.];
    y.extend(
        rows.windows(2)
            .map(|p| (geo::center(p[0].bbox)[1] + geo::center(p[1].bbox)[1]) / 2.),
    );
    y.push(h);
    if rows.len() < 2 || !increasing(&y) {
        return Err("row_tracks");
    }
    let occupancy = rows.iter().map(|row| columns(row, &x)).collect::<Vec<_>>();
    let first = occupancy
        .iter()
        .position(|v| v.as_ref().is_some_and(|v| v.len() == cols))
        .unwrap_or(0);
    let headers = (0..first)
        .map(|i| header(&rows[i], &rows[i + 1], &x))
        .collect::<Vec<_>>();
    let represented = headers.iter().enumerate().all(|(i, spans)| match spans {
        Some(spans) => {
            spans
                .iter()
                .flat_map(|&(a, b)| a..b)
                .collect::<HashSet<_>>()
                .len()
                == cols
        }
        None => occupancy[i].as_ref().is_some_and(|v| v.len() == cols),
    });
    d["first_dense_row"] = json!(first);
    d["header_representable"] = json!(represented);
    if !represented {
        return Err("header_requires_rowspan");
    }
    let mut specs = Vec::new();
    let mut stable = 0_usize;
    for (i, occupied) in occupancy.into_iter().enumerate() {
        let spec = |a, b| Spec::new(i, a, 1, b - a, [x[a], y[i], x[b], y[i + 1]]);
        if let Some(Some(spans)) = headers.get(i) {
            specs.extend(spans.iter().map(|&(a, b)| spec(a, b)));
            stable += 1
        } else {
            stable += usize::from(occupied.ok_or("grid_specs")?.len() >= 2);
            specs.extend((0..cols).map(|c| spec(c, c + 1)))
        }
    }
    let mut grid = Grid::new(source, rows.len(), cols, specs);
    grid.row_stability = stable as f64 / rows.len() as f64;
    if grid.row_stability < SUPPORT {
        return Err("row_stability");
    }
    grid.structure_support = if source == "sparse_grid" {
        anchor.max(physical)
    } else {
        alignment
    };
    grid.column_stability = alignment;
    grid.require_atomic_tokens = true;
    checked(&grid, t, d)
}
/// 固定按弱物理网格、纯文本和键值对顺序验证，向调用者保留被淘汰来源的原因。
pub(super) fn build(r: Region, t: &Text, mut trace: Option<&mut Vec<Value>>) -> Vec<Candidate> {
    let physical = evidence(r, t);
    let mut candidates = Vec::new();
    for source in ["sparse_grid", "text_grid", "key_value"] {
        if source == "sparse_grid" && physical == 0. {
            continue;
        }
        let mut d = json!({"source":source,"raw_visual_rows":t.rows.len()});
        let out = aligned(r, t, source, physical, &mut d);
        d["first_rejection_gate"] = json!(out.as_ref().err());
        if let Ok(candidate) = out {
            d["score"] = json!(candidate.score);
            candidates.push(candidate)
        }
        if let Some(ds) = trace.as_deref_mut() {
            ds.push(d)
        }
    }
    candidates
}
