//! 稀疏物理边界和正文对齐共同支持的单元网格。
use super::*;
use std::collections::BTreeSet;
struct Layout {
    cols: usize,
    start: usize,
    end: usize,
}
/// 优先选择连续重复行最多的布局，同长度时依次比较频次、列数和最晚的结束行。
fn dense(t: &Text) -> Option<Layout> {
    let mut rows = BTreeMap::<usize, Vec<usize>>::new();
    for row in &t.rows {
        if row.tokens.len() >= 2 {
            rows.entry(row.tokens.len())
                .or_default()
                .push(row.row_index)
        }
    }
    let (len, _, cols, end) = rows
        .into_iter()
        .filter_map(|(cols, ids)| {
            let run = ids.chunk_by(|a, b| *b == a + 1).max_by_key(|p| p.len())?;
            (run.len() >= 2).then_some((run.len(), ids.len(), cols, run[run.len() - 1] + 1))
        })
        .max()?;
    Some(Layout {
        cols,
        start: end - len,
        end,
    })
}
/// 表边附近的线段统一吸附至实际裁剪框。
fn snap(x: f64, w: f64, tol: f64) -> f64 {
    if x <= tol {
        0.
    } else if w - x <= tol {
        w
    } else {
        x
    }
}
/// 只保留纵向覆盖达到四分之三的竖线，并取最弱一条内部轨道的支持度。
fn vertical(rules: &[Rule], w: f64, h: f64, tol: f64) -> (Vec<f64>, f64) {
    let mut xs = vec![0., w];
    let mut min = 1_f64;
    for (c, _) in clusters(rules.iter().filter(|r| r.vertical).map(|r| r.pos), tol) {
        let support = separator(rules, true, c, 0., h, tol);
        if support < 0.75 {
            continue;
        }
        let x = snap(c, w, tol);
        xs.push(x);
        if tol < x && x < w - tol {
            min = min.min(support)
        }
    }
    (unique(xs), min)
}
/// 细横条和表头底色的重复边缘可以替代实线。
fn rectangles(r: Region, t: &Text, tol: f64) -> Vec<f64> {
    let [w, h] = r.size();
    let em = t.median_glyph_height;
    let mut edges = vec![];
    for rect in &r.page.rectangles {
        if rect.segment_count != 5 || !(rect.fill_visible || rect.stroke_visible) {
            continue;
        }
        let Some(b) = geo::normalize(Some(rect.bbox), false).and_then(|b| r.local(b, 0.)) else {
            continue;
        };
        if width(b) >= 2. * t.median_glyph_width
            && (height(b) <= (0.4 * em).max(1.5)
                || b[1] <= (0.3 * h).min(3. * em) && height(b) <= 3. * em)
        {
            edges.extend([b[0].max(0.), b[2].min(w)])
        }
    }
    unique(
        clusters(edges, tol)
            .into_iter()
            .filter(|(p, g)| g.len() >= 2 || *p <= tol || w - *p <= tol)
            .map(|p| p.0)
            .chain([0., w]),
    )
}
struct Hypothesis {
    evidence: &'static str,
    x: Vec<f64>,
    start: usize,
    physical: BTreeSet<usize>,
    strength: f64,
    occupied: Vec<Vec<usize>>,
    support: Option<(f64, f64)>,
}
/// 每行都要有足够多的非空列，每列的覆盖率和整体平均覆盖率同时满足阈值。
fn support(occupied: &[Vec<usize>], cols: usize) -> Option<(f64, f64)> {
    let required = 2.max((cols * 3).div_ceil(5));
    if occupied.len() < 2 || cols < 2 || occupied.iter().any(|v| v.len() < required) {
        return None;
    }
    let mut counts = vec![0_usize; cols];
    for &i in occupied.iter().flatten() {
        counts[i] += 1
    }
    let v = counts
        .into_iter()
        .map(|n| n as f64 / occupied.len() as f64)
        .collect::<Vec<_>>();
    let min = v.iter().copied().fold(1., f64::min);
    // 逐列阈值已覆盖最常见首列的支持度要求。
    if min < 0.6 {
        return None;
    }
    let mean = support_mean(&v);
    (mean >= 0.8).then_some((min, mean))
}
/// 在竖线与矩形均不足时才用词元缝隙推断整表的横向边界。
fn hypotheses(
    t: &Text,
    w: f64,
    tol: f64,
    vertical: Vec<f64>,
    minimum: f64,
    edges: Vec<f64>,
) -> Vec<Hypothesis> {
    let Some(layout) = dense(t) else {
        return vec![];
    };
    let Layout { cols, start, end } = layout;
    let by_id = t.index();
    let centers = t
        .rows
        .iter()
        .map(|r| {
            r.glyph_ids
                .iter()
                .map(|id| geo::center(by_id[id].bbox)[0])
                .collect()
        })
        .collect::<Vec<Vec<_>>>();
    let positions = vertical.iter().chain(&edges).copied().collect::<Vec<_>>();
    let build = |x: Vec<f64>, evidence: &'static str, strength: f64| {
        let occupied = kernel::row_occupancy(centers.clone(), x.clone()).unwrap_or_default();
        let support = support(&occupied[start..], x.len() - 1);
        let physical = (1..x.len() - 1)
            .filter(|&i| {
                evidence != "text_network" || positions.iter().any(|p| (x[i] - p).abs() <= tol)
            })
            .collect();
        Hypothesis {
            evidence,
            x,
            start,
            physical,
            strength,
            occupied,
            support,
        }
    };
    let mut output = Vec::new();
    if vertical.len() == cols + 1 || vertical.len() == cols + 2 {
        let strength = if vertical.len() == cols + 1 {
            1.
        } else {
            minimum
        };
        let h = build(vertical, "vertical_text", strength);
        if h.support.is_some() {
            output.push(h)
        }
    }
    let rect = unique(edges.into_iter().map(|p| snap(p, w, tol)));
    if rect.len() == cols + 1 {
        let h = build(rect, "rect_text", 1.);
        if h.support.is_some() {
            let signature = |h: &Hypothesis| {
                h.x.iter()
                    .map(|c| (c / tol).round_ties_even())
                    .collect::<Vec<f64>>()
            };
            if let Some(prev) = output.iter_mut().find(|p| signature(p) == signature(&h)) {
                if h.strength > prev.strength {
                    *prev = h
                }
            } else {
                output.push(h)
            }
        }
    }
    if output.is_empty() {
        let mut xs = vec![0.];
        xs.extend((1..cols).map(|i| {
            median(
                t.rows[start..end]
                    .iter()
                    .map(|r| (r.tokens[i - 1].bbox[2] + r.tokens[i].bbox[0]) / 2.)
                    .collect(),
            )
        }));
        xs.push(w);
        if increasing(&xs) {
            output.push(build(xs, "text_network", 1.))
        }
    }
    output
}
/// 两行之间的最长物理横线优先，同长度按最初输入顺序选择。
fn rows(t: &Text, rules: &[Rule], h: f64) -> Option<Vec<f64>> {
    if t.rows.len() < 2 {
        return None;
    }
    let mut y = vec![0.];
    for p in t.rows.windows(2) {
        let (a, b) = (p[0].bbox, p[1].bbox);
        let line = rules
            .iter()
            .rev()
            .filter(|l| !l.vertical && a[3] - 0.5 <= l.pos && l.pos <= b[1] + 0.5)
            .max_by(|a, b| a.length().total_cmp(&b.length()));
        y.push(line.map_or_else(|| (geo::center(a)[1] + geo::center(b)[1]) / 2., |l| l.pos))
    }
    y.push(h);
    increasing(&y).then_some(y)
}
impl Hypothesis {
    /// 先建立缺少内横线的跨行表头，再把子列按最近中心分配给首层标题。
    fn headers(&self, t: &Text, y: &[f64], rules: &[Rule], tol: f64) -> Option<Vec<Spec>> {
        let x = &self.x;
        let mut specs = vec![];
        let mut present = BTreeSet::new();
        for (i, p) in x.windows(2).enumerate() {
            let v = separator(rules, false, y[1], p[0], p[1], tol);
            if v <= 0.2 {
                specs.push(spec(x, y, 0, i, 2, i + 1))
            } else if v >= 0.8 {
                present.insert(i);
            } else {
                return None;
            }
        }
        let top = &t.rows[0].tokens;
        let columns = top.iter().filter_map(|v| locate(x, geo::center(v.bbox)[0]));
        let centers = top
            .iter()
            .zip(columns)
            .filter(|(_, c)| present.contains(c))
            .map(|(v, _)| geo::center(v.bbox)[0])
            .collect::<Vec<_>>();
        let mut groups = vec![vec![]; centers.len()];
        for &c in self.occupied[1].iter().filter(|i| present.contains(i)) {
            let p = (x[c] + x[c + 1]) / 2.;
            let i = (0..centers.len())
                .min_by(|&a, &b| (p - centers[a]).abs().total_cmp(&(p - centers[b]).abs()))?;
            groups[i].push(c)
        }
        let mut covered = BTreeSet::new();
        for (g, p) in groups.iter().zip(centers) {
            let (a, b) = (*g.first()?, g.last()? + 1);
            if g.len() != b - a || p < x[a] || p > x[b] {
                return None;
            }
            specs.push(spec(x, y, 0, a, 1, b));
            covered.extend(a..b)
        }
        specs.extend(
            present
                .difference(&covered)
                .map(|&i| spec(x, y, 0, i, 1, i + 1)),
        );
        specs.extend(present.into_iter().map(|i| spec(x, y, 1, i, 2, i + 1)));
        Some(specs)
    }
    /// 物理边界允许切开紧邻词元，绝不允许切开字形或跨列单元格。
    fn splits(&self, t: &Text, specs: &[Spec]) -> Choice<usize> {
        let x = &self.x;
        let margin = (0.05 * t.median_glyph_width).max(0.25);
        let by_id = t.index();
        let mut masked = HashSet::new();
        for s in specs {
            for r in s.row..s.row + s.rowspan {
                for c in s.col + 1..s.col + s.colspan {
                    masked.insert((r, c));
                }
            }
        }
        let mut count = 0;
        for row in &t.rows {
            for token in &row.tokens {
                for (i, &p) in x.iter().enumerate().take(x.len() - 1).skip(1) {
                    let cuts = |b: Box4| b[0] + margin < p && p < b[2] - margin;
                    if masked.contains(&(row.row_index, i)) || !cuts(token.bbox) {
                        continue;
                    }
                    if !self.physical.contains(&i)
                        || token.glyph_ids.iter().any(|id| cuts(by_id[id].bbox))
                    {
                        return Err("token_split");
                    }
                    count += 1
                }
            }
        }
        Ok(count)
    }
    /// 明确的分隔证据和满文字覆盖必须同时成立，并逐项审计评分来源。
    fn candidate(
        &self,
        t: &Text,
        rules: &[Rule],
        h: f64,
        tol: f64,
        d: &mut Value,
    ) -> Choice<Candidate> {
        let x = &self.x;
        let y = rows(t, rules, h).ok_or("row_tracks")?;
        let (min, mean) = self.support.ok_or("anchor_support")?;
        let (rows, cols) = (y.len() - 1, x.len() - 1);
        let (mut specs, start) = match self.start {
            0 | 1 => (vec![], 0),
            2 => (self.headers(t, &y, rules, tol).ok_or("header_topology")?, 2),
            _ => return Err("header_topology"),
        };
        for i in start..rows {
            specs.extend((0..cols).map(|j| spec(x, &y, i, j, i + 1, j + 1)))
        }
        let splits = self.splits(t, &specs)?;
        let mut grid = Grid::new("sparse_hybrid", rows, cols, specs);
        grid.structure_support = self.strength;
        grid.column_stability = mean.min(1.);
        grid.use_grid_index = true;
        grid.issues = vec![
            format!("evidence={}", self.evidence),
            format!("body_start={}", self.start),
            format!("minimum_column_support={min:.4}"),
            format!("overall_anchor_support={mean:.4}"),
            format!("physical_boundaries={}", self.physical.len()),
            format!("physically_justified_token_splits={splits}"),
        ];
        let mut diag = grid::Diagnostic::default();
        let c = grid
            .evaluate(t, &mut diag)
            .ok_or(diag.gate.unwrap_or("candidate_hard_gate"))?;
        if c.text_capture < 1.
            || c.order_consistency < 1.
            || diag.ambiguity.unwrap_or(1.) > 0.
            || c.score < 0.98
        {
            return Err("verified_integrity");
        }
        if let Some(m) = d.as_object_mut() {
            let v = json!({"grid":{"rows":rows,"cols":cols},"body_start":self.start,"x_tracks":x,"physical_boundaries":self.physical,
            "minimum_column_support":min,"overall_anchor_support":mean,"body_occupancies":&self.occupied[self.start..],"physically_justified_token_splits":splits,"score":c.score});
            m.extend(v.as_object().unwrap().clone())
        }
        Ok(c)
    }
}
/// 所有高置信假设必须产生相同跨度，拓扑冲突时不取其一。
pub(super) fn build(r: Region, t: &Text, mut trace: Option<&mut Vec<Value>>) -> Vec<Candidate> {
    let [w, h] = r.size();
    let rules = r.rules();
    let n = rules
        .iter()
        .filter(|l| !l.vertical && l.length() >= 0.5 * w)
        .count();
    let tol = (0.25 * t.median_glyph_height).max(1.);
    let (xs, min) = vertical(&rules, w, h, tol);
    if n < 2 && xs.len() < 3 {
        if let Some(d) = trace {
            d.push(json!({"source":"sparse_hybrid","first_rejection_gate":"physical_sparse_evidence","long_horizontal_rules":n,"vertical_tracks":xs.len()}))
        }
        return vec![];
    }
    let mut output = Vec::new();
    for hyp in hypotheses(t, w, tol, xs, min, rectangles(r, t, tol)) {
        let mut d = if trace.is_some() {
            json!({"source":"sparse_hybrid","evidence":hyp.evidence,"long_horizontal_rules":n})
        } else {
            Value::Null
        };
        let c = hyp.candidate(t, &rules, h, tol, &mut d);
        if let Some(v) = trace.as_deref_mut() {
            d["first_rejection_gate"] = json!(c.as_ref().err());
            v.push(d)
        }
        if let Ok(c) = c {
            output.push(c)
        }
    }
    let shapes = output
        .iter()
        .map(Candidate::topology)
        .collect::<HashSet<_>>();
    if shapes.len() > 1 {
        if let Some(d) = trace {
            d.push(json!({"source":"sparse_hybrid","first_rejection_gate":"topology_ambiguity","topology_count":shapes.len()}))
        }
        return vec![];
    }
    output.truncate(1);
    output
}
