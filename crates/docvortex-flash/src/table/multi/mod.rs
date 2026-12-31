//! 多行少线表的共享列锚、物理带和逻辑行验证。
use super::*;
use std::collections::BTreeSet;
#[derive(Clone, Copy)]
pub(super) struct Rect {
    pub bbox: Box4,
    pub fill: bool,
}
pub(super) struct Columns {
    pub evidence: &'static str,
    pub x: Vec<f64>,
    pub physical: BTreeSet<usize>,
    pub filled: usize,
}
/// 表内可见矩形的局部几何，同时记录填充和描边。
pub(super) fn rectangles(r: Region) -> Vec<Rect> {
    let [w, h] = r.size();
    r.page
        .rectangles
        .iter()
        .filter_map(|v| {
            if v.segment_count != 5 || !(v.fill_visible || v.stroke_visible) {
                return None;
            }
            let b = r.local(geo::normalize(Some(v.bbox), false)?, 0.)?;
            let bbox = geo::intersection(b, [0., 0., w, h]);
            geo::nonempty(bbox).then_some(Rect {
                bbox,
                fill: v.fill_visible,
            })
        })
        .collect()
}
/// 从可复现的正文行选择最多二十个叶子列。
pub(super) fn target(t: &Text) -> Option<usize> {
    let mut counts = [0_usize; 21];
    for n in t
        .rows
        .iter()
        .map(|r| r.tokens.len())
        .filter(|n| (2..=20).contains(n))
    {
        counts[n] += 1
    }
    counts.iter().rposition(|&n| n >= 2)
}
/// 稳定的公共空隙优先于相邻词元的中位分隔，再用没有跨越多列的词元收紧边界。
pub(super) fn text_tracks(t: &Text, w: f64, n: usize) -> Option<Vec<f64>> {
    let rows = t
        .rows
        .iter()
        .filter(|r| r.tokens.len() == n)
        .collect::<Vec<_>>();
    if rows.len() < 2 {
        return None;
    }
    let mut x = vec![0.];
    for i in 1..n {
        let (l, r): (Vec<_>, Vec<_>) = rows
            .iter()
            .map(|row| (row.tokens[i - 1].bbox[2], row.tokens[i].bbox[0]))
            .unzip();
        let (a, b) = (maximum(&l), minimum(&r));
        let p = if a < b {
            (a + b) / 2.
        } else {
            median(l.iter().zip(&r).map(|(a, b)| (a + b) / 2.).collect())
        };
        if p <= 0. || p >= w {
            return None;
        }
        x.push(p)
    }
    x.push(w);
    let boxes = t
        .rows
        .iter()
        .flat_map(|r| r.tokens.iter().map(|v| v.bbox))
        .filter(|b| {
            x[1..n]
                .iter()
                .filter(|&&p| b[0] < p && p < b[2])
                .take(2)
                .count()
                < 2
        })
        .collect::<Vec<_>>();
    for i in 1..n {
        let (mut low, mut high) = (f64::NEG_INFINITY, f64::INFINITY);
        for &b in &boxes {
            let center = geo::center(b)[0];
            if center < x[i] {
                low = low.max(b[2])
            }
            if center > x[i] {
                high = high.min(b[0])
            }
        }
        if x[i - 1] < low && low < high && high < x[i + 1] {
            x[i] = (low + high) / 2.
        }
    }
    let min = (0.5 * t.median_glyph_width).max(1.);
    x.windows(2).all(|p| p[1] - p[0] >= min).then_some(x)
}
/// 筛出覆盖整表且不与上下外框重合的横线。
fn internal(lines: &[Rule], w: f64, h: f64) -> impl Iterator<Item = f64> + '_ {
    lines
        .iter()
        .filter(move |l| {
            !l.vertical && l.length() >= 0.9 * w && 0.01 * h < l.pos && l.pos < 0.99 * h
        })
        .map(|l| l.pos)
}
/// 以重复矩形边、横线或首列记录确定多行表的证据类型。
pub(super) fn columns(t: &Text, w: f64, lines: &[Rule], rects: &[Rect]) -> Choice<Columns> {
    let cols = target(t).ok_or("column_count")?;
    let em = t.median_glyph_height;
    let tol = (0.25 * em).max(1.);
    let edge = tol.max(1.5 * em);
    let coords = clusters(rects.iter().flat_map(|r| [r.bbox[0], r.bbox[2]]), tol);
    let bounds = unique(
        coords
            .into_iter()
            .filter(|(_, g)| g.len() >= 2)
            .map(|(v, _)| {
                if v <= edge {
                    0.
                } else if w - v <= edge {
                    w
                } else {
                    v
                }
            })
            .chain([0., w]),
    );
    let (x, physical) = if bounds.len() == cols + 1 {
        (bounds, (1..cols).collect::<BTreeSet<_>>())
    } else {
        (
            text_tracks(t, w, cols).ok_or("column_tracks")?,
            BTreeSet::new(),
        )
    };
    let filled = clusters(
        rects
            .iter()
            .filter(|r| r.fill && height(r.bbox) >= 0.75 * em && width(r.bbox) >= 0.08 * w)
            .map(|r| geo::center(r.bbox)[1]),
        tol.max(0.5 * em),
    )
    .len();
    let h = t
        .rows
        .iter()
        .map(|r| r.bbox[3])
        .reduce(f64::max)
        .unwrap_or(0.);
    let evidence = if filled >= 2 && !physical.is_empty() {
        "filled_record"
    } else if internal(lines, w, h).next().is_some() {
        "rule_band"
    } else {
        "keyed_record"
    };
    Ok(Columns {
        evidence,
        x,
        physical,
        filled,
    })
}
/// 以字形中心确定行占用；恰在分界的字形计入前一列。
fn occupancy(t: &Text, x: &[f64]) -> Vec<HashSet<usize>> {
    let index = t.index();
    t.rows
        .iter()
        .map(|r| {
            r.glyph_ids
                .iter()
                .filter_map(|id| locate(x, geo::center(index[id].bbox)[0]))
                .collect()
        })
        .collect()
}
/// 行框异常高时不能把复合数学式拆为独立数据行。
fn formula(t: &Text, header: f64) -> bool {
    t.rows
        .iter()
        .any(|r| geo::center(r.bbox)[1] > header && height(r.bbox) > 3. * t.median_glyph_height)
}
/// 文字不能跨越列界，每条推断的非物理列缝至少要有三行提供双侧证据。
fn gutters(t: &Text, x: &[f64], physical: &BTreeSet<usize>, header: f64, d: &mut Value) -> bool {
    let margin = (0.03 * t.median_glyph_width).max(0.15);
    let min = (0.1 * t.median_glyph_width).max(0.25);
    let mut boxes = vec![vec![]; t.rows.len()];
    for g in &t.glyphs {
        if geo::center(t.rows[g.visual_row].bbox)[1] > header {
            boxes[g.visual_row].push(g.bbox)
        }
    }
    let mut supports = vec![];
    for (i, &p) in x.iter().enumerate().take(x.len() - 1).skip(1) {
        if boxes
            .iter()
            .flatten()
            .any(|b| b[0] + margin < p && p < b[2] - margin)
        {
            d["failed_gutter_boundary"] = json!(i);
            d["failed_gutter_reason"] = json!("glyph_crossing");
            return false;
        }
        if physical.contains(&i) {
            supports.push(t.rows.len());
            continue;
        }
        let (mut n, mut stable) = (0, 0);
        for row in &boxes {
            let Some(a) = row
                .iter()
                .map(|b| b[2])
                .filter(|&v| v <= p)
                .reduce(f64::max)
            else {
                continue;
            };
            let Some(b) = row
                .iter()
                .map(|b| b[0])
                .filter(|&v| v >= p)
                .reduce(f64::min)
            else {
                continue;
            };
            n += 1;
            stable += usize::from(b - a >= min);
        }
        if n < 3 || stable * 5 < 4 * n {
            d["failed_gutter_boundary"] = json!(i);
            d["failed_gutter_reason"] = json!("support");
            d["failed_gutter_comparable"] = json!(n);
            d["failed_gutter_stable"] = json!(stable);
            return false;
        }
        supports.push(stable)
    }
    d["gutter_supports"] = json!(supports);
    true
}
/// 三线表中，仅多行完整表头或多列同时换组时启用该网格。
pub(super) fn rule_band(r: Region, t: &Text, trace: Option<&mut Vec<Value>>) -> Option<Candidate> {
    let [w, h] = r.size();
    let lines = r.rules();
    let tol = (0.15 * t.median_glyph_height).max(1.);
    let ys = unique(
        lines
            .iter()
            .filter(|l| !l.vertical && l.length() >= 0.9 * w)
            .map(|l| l.pos),
    );
    let &[top, edge, bottom] = ys.as_slice() else {
        return None;
    };
    if top > tol
        || h - bottom > tol
        || lines
            .iter()
            .any(|l| l.vertical && tol < l.pos && l.pos < w - tol)
    {
        return None;
    }
    let header = t
        .rows
        .iter()
        .filter(|r| r.bbox[3] <= edge + 0.5)
        .collect::<Vec<_>>();
    let body = t
        .rows
        .iter()
        .filter(|r| r.bbox[1] >= edge - 0.5)
        .collect::<Vec<_>>();
    if !(1..=3).contains(&header.len())
        || body.len() < 3
        || header.len() + body.len() != t.rows.len()
        || formula(t, edge)
    {
        return None;
    }
    let hyp = columns(t, w, &lines, &rectangles(r)).ok()?;
    let x = &hyp.x;
    let cols = x.len() - 1;
    let all = occupancy(t, x);
    let occ = body.iter().map(|r| &all[r.row_index]).collect::<Vec<_>>();
    let common = (0..cols)
        .filter(|i| occ.iter().all(|row| row.contains(i)))
        .collect::<Vec<_>>();
    let prefix = common.first().copied().unwrap_or(0);
    let mut spans = HashMap::new();
    if prefix != 0 {
        let mut starts = occ
            .iter()
            .enumerate()
            .filter_map(|(i, c)| (c.len() == cols).then_some(i))
            .collect::<Vec<_>>();
        if prefix < 2
            || cols - prefix < 2
            || common.len() != cols - prefix
            || starts.len() < 3
            || starts[0] != 0
            || occ
                .iter()
                .any(|c| c.len() != cols && c.len() != common.len())
        {
            return None;
        }
        starts.push(body.len());
        for p in starts.windows(2) {
            if p[1] - p[0] < 2 {
                return None;
            }
            spans.insert(p[0], p[1]);
        }
    } else if header.len() == 1 || occ.iter().any(|c| c.len() != cols) {
        return None;
    }
    if (0..cols).any(|c| !header.iter().any(|r| all[r.row_index].contains(&c)))
        || header.len() > 1 && all[header.last()?.row_index].len() != cols
    {
        return None;
    }
    let margin = (0.05 * t.median_glyph_width).max(0.25);
    if header.iter().flat_map(|r| &r.tokens).any(|v| {
        x[1..cols]
            .iter()
            .any(|&p| v.bbox[0] + margin < p && p < v.bbox[2] - margin)
    }) || !gutters(t, x, &hyp.physical, edge, &mut Value::Null)
    {
        return None;
    }
    let mut y = vec![0., edge];
    for pair in body.windows(2) {
        let (a, b) = (pair[0].bbox[3], pair[1].bbox[1]);
        if a > b + 0.5 {
            return None;
        }
        y.push((a + b) / 2.)
    }
    y.push(h);
    let mut specs = atomic(x, &y[..2]);
    for i in 0..body.len() {
        for c in 0..cols {
            let end = if c < prefix {
                let Some(&v) = spans.get(&i) else { continue };
                v
            } else {
                i + 1
            };
            specs.push(spec(x, &y, i + 1, c, end + 1, c + 1))
        }
    }
    let mut grid = Grid::new("sparse_multiline", body.len() + 1, cols, specs);
    grid.use_grid_index = true;
    grid.issues = vec![
        "evidence=physical_header_band".into(),
        format!("wrapped_header_rows={}", header.len()),
        format!("descriptor_columns={prefix}"),
    ];
    let mut d = json!({"source":"sparse_multiline","evidence":"physical_header_band"});
    let c = checked(&grid, t, &mut d).ok().filter(|c| integrity(c, &d));
    if let Some(trace) = trace {
        trace.push(d)
    }
    c
}
mod grouped;
mod rows;
/// 从表头内的横线选择最长分界，长度相同时选择接近表头中心者。
fn header_edge(t: &Text, rules: &[Rule], bottom: f64, w: f64) -> Option<f64> {
    let mut rows = t.rows.iter().filter(|r| geo::center(r.bbox)[1] < bottom);
    let top = rows.next()?.bbox[3] - 0.5;
    rows.next()?;
    rules
        .iter()
        .rev()
        .filter(|l| !l.vertical && l.length() >= 0.2 * w && top < l.pos && l.pos < bottom - 0.5)
        .max_by(|a, b| {
            a.length().total_cmp(&b.length()).then_with(|| {
                (b.pos - bottom / 2.)
                    .abs()
                    .total_cmp(&(a.pos - bottom / 2.).abs())
            })
        })
        .map(|l| l.pos)
}
/// 处理跨两行的标题和局部横线，允许顶层只有部分标题拥有下层子列。
fn two_layers(t: &Text, x: &[f64], bottom: f64, edge: f64, rules: &[Rule]) -> Option<Vec<Spec>> {
    let tol = (0.25 * t.median_glyph_height).max(1.);
    let y = [0., edge, bottom];
    let mut specs = vec![];
    let mut present = BTreeSet::new();
    for (i, p) in x.windows(2).enumerate() {
        let v = separator(rules, false, edge, p[0], p[1], tol);
        if v <= 0.2 {
            specs.push(spec(x, &y, 0, i, 2, i + 1))
        } else if v >= 0.8 {
            present.insert(i);
        } else {
            return None;
        }
    }
    let occ = occupancy(t, x);
    let mut centers = vec![];
    let mut children = BTreeSet::new();
    for row in &t.rows {
        let p = geo::center(row.bbox)[1];
        if (0.0..=edge).contains(&p) {
            centers.extend(row.tokens.iter().map(|v| geo::center(v.bbox)[0]))
        }
        if edge < p && p < bottom {
            children.extend(occ[row.row_index].iter().copied())
        }
    }
    let mut groups = vec![vec![]; centers.len()];
    for &c in children.intersection(&present) {
        let p = (x[c] + x[c + 1]) / 2.;
        let i = (0..centers.len())
            .min_by(|&a, &b| (p - centers[a]).abs().total_cmp(&(p - centers[b]).abs()))?;
        groups[i].push(c)
    }
    let mut covered = BTreeSet::new();
    for (g, center) in groups.iter().zip(centers) {
        if g.is_empty() {
            continue;
        }
        let (a, b) = (g[0], g.last()? + 1);
        if b - a != g.len() || center < x[a] || center > x[b] {
            return None;
        }
        specs.push(spec(x, &y, 0, a, 1, b));
        covered.extend(a..b)
    }
    specs.extend(
        present
            .difference(&covered)
            .map(|&i| spec(x, &y, 0, i, 1, i + 1)),
    );
    specs.extend(present.into_iter().map(|i| spec(x, &y, 1, i, 2, i + 1)));
    Some(specs)
}
/// 组合表头与多行记录并验证原字、顺序和完整性，保留第一处拒绝条件。
fn candidate(r: Region, t: &Text, d: &mut Value) -> Choice<Candidate> {
    let rules = r.rules();
    let w = r.size()[0];
    let hyp = columns(t, w, &rules, &rectangles(r))?;
    let x = &hyp.x;
    let cols = x.len() - 1;
    d["target_cols"] = json!(cols);
    d["x_tracks"] = json!(x);
    d["physical_boundaries"] = json!(hyp.physical);
    d["filled_band_count"] = json!(hyp.filled);
    d["evidence"] = json!(hyp.evidence);
    let edge = rows::boundary(t, &hyp, &rules, r.size()).ok_or("header_boundary")?;
    if formula(t, edge) {
        return Err("overlapping_formula_rows");
    }
    let body = rows::body(t, &hyp, &rules, edge, r.size(), d)?;
    if !gutters(t, x, &hyp.physical, edge, d) {
        return Err("gutter_support");
    }
    let (headers, mut specs) = if let Some(v) = header_edge(t, &rules, edge, w) {
        (
            2,
            two_layers(t, x, edge, v, &rules).ok_or("header_topology")?,
        )
    } else {
        (1, atomic(x, &[0., edge]))
    };
    body.append(t, &hyp, headers, &mut specs);
    let n = body.groups.len();
    let mut grid = Grid::new("sparse_multiline", n + headers, cols, specs);
    grid.use_grid_index = true;
    grid.issues = vec![
        format!("evidence={}", hyp.evidence),
        format!("header_rows={headers}"),
        format!("logical_body_rows={n}"),
        format!("key_col={}", body.key),
        format!("filled_band_count={}", hyp.filled),
    ];
    let mut diag = json!({});
    let c = checked(&grid, t, &mut diag)?;
    d["candidate_components"] = json!({"text_capture":c.text_capture,"order_consistency":c.order_consistency,"score":c.score,"ambiguous_glyph_ratio":diag["ambiguous_glyph_ratio"]});
    d["candidate_diagnostics"] = diag;
    if !integrity(&c, &d["candidate_diagnostics"]) {
        return Err("verified_integrity");
    }
    if hyp.evidence == "keyed_record" && n < 3 {
        return Err("record_count");
    }
    d["grid"] = json!({"rows":c.rows,"cols":cols});
    d["header_bottom"] = json!(edge);
    d["header_rows"] = json!(headers);
    d["score"] = json!(c.score);
    d["token_split_count"] = d["candidate_diagnostics"]["token_split_count"].clone();
    Ok(c)
}
/// 常规多行候选未通过时，独立尝试由整行组标题划分的表格。
pub(super) fn build(r: Region, t: &Text, mut trace: Option<&mut Vec<Value>>) -> Vec<Candidate> {
    let mut d = json!({"source":"sparse_multiline"});
    let result = candidate(r, t, &mut d);
    d["first_rejection_gate"] = json!(result.as_ref().err());
    if let Some(v) = trace.as_deref_mut() {
        v.push(d)
    }
    if let Ok(c) = result {
        return vec![c];
    }
    let mut record = json!({"source":"sparse_multiline","evidence":"grouped_rule_band"});
    let out = grouped::build(r, t, &mut record);
    record["first_rejection_gate"] = json!(out.as_ref().err());
    if let Some(v) = trace {
        v.push(record)
    }
    out.into_iter().collect()
}
