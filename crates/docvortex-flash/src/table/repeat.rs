//! 由横带限定的成对数据、重复记录和左侧跨行单元格。
use super::*;
/// 在每个独立横带中校验两个数值基线及居中的说明文字。
pub(super) fn paired(r: Region, original: &Text, t: &Text) -> Option<Candidate> {
    if t.rows.len() <= original.rows.len() {
        return None;
    }
    let [w, h] = r.size();
    let lines = r.rules();
    let tol = (0.12 * t.median_glyph_height).max(0.6);
    let y = unique(
        lines
            .iter()
            .filter(|l| !l.vertical && l.length() >= 0.9 * w)
            .map(|l| l.pos),
    );
    if y.len() < 5
        || y[0] > tol
        || h - y.last()? > tol
        || lines.iter().any(|l| {
            if l.vertical {
                tol < l.pos && l.pos < w - tol
            } else {
                y.iter().all(|p| (p - l.pos).abs() > tol)
            }
        })
    {
        return None;
    }
    let x = multi::columns(original, w, &lines, &multi::rectangles(r))
        .ok()?
        .x;
    let cols = x.len() - 1;
    if cols < 3 {
        return None;
    }
    let headers = t
        .rows
        .iter()
        .filter(|v| v.bbox[3] <= y[1])
        .collect::<Vec<_>>();
    if headers.len() != 1
        || headers[0].bbox[1] < y[0]
        || t.glyphs
            .iter()
            .any(|g| !x.windows(2).any(|p| p[0] <= g.bbox[0] && g.bbox[2] <= p[1]))
    {
        return None;
    }
    let mut specs = atomic(&x, &[0., y[1]]);
    let mut row = 1;
    for edge in y[1..].windows(2) {
        let (a, b) = (edge[0], edge[1]);
        let mut labels = vec![];
        let mut data = BTreeMap::<usize, Vec<&Glyph>>::new();
        for g in &t.glyphs {
            let c = geo::center(g.bbox)[1];
            if c <= a || c >= b {
                continue;
            }
            if g.bbox[1] < a || g.bbox[3] > b {
                return None;
            }
            if g.bbox[2] <= x[1] {
                labels.push(g)
            }
            if g.bbox[0] >= x[1] {
                data.entry(g.visual_row).or_default().push(g)
            }
        }
        let rows = data.into_values().collect::<Vec<_>>();
        if rows.len() != 2
            || labels.is_empty()
            || labels.iter().any(|g| g.visual_row != labels[0].visual_row)
        {
            return None;
        }
        let center = |v: &[&Glyph]| median(v.iter().map(|g| geo::center(g.bbox)[1]).collect());
        let (top, mid, low) = (center(&rows[0]), center(&labels), center(&rows[1]));
        if !(top < mid && mid < low) || (mid - (top + low) / 2.).abs() > tol {
            return None;
        }
        for line in &rows {
            for p in x[1..].windows(2) {
                let mut owned = line
                    .iter()
                    .filter(|g| p[0] <= g.bbox[0] && g.bbox[2] <= p[1])
                    .collect::<Vec<_>>();
                owned.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
                if !numeric::value(&owned.iter().map(|g| g.text.as_str()).collect::<String>()) {
                    return None;
                }
            }
        }
        let u = rows[0].iter().map(|g| g.bbox[3]).reduce(f64::max)?;
        let v = rows[1].iter().map(|g| g.bbox[1]).reduce(f64::min)?;
        if u >= v {
            return None;
        }
        let cut = (u + v) / 2.;
        specs.push(Spec::new(row, 0, 2, 1, [x[0], a, x[1], b]));
        for (i, (top, end)) in [(a, cut), (cut, b)].into_iter().enumerate() {
            for c in 1..cols {
                specs.push(Spec::new(row + i, c, 1, 1, [x[c], top, x[c + 1], end]))
            }
        }
        row += 2;
    }
    let mut grid = Grid::new("sparse_hybrid", row, cols, specs);
    grid.issues = vec!["evidence=banded_rowspan".into()];
    grid.use_grid_index = true;
    let mut d = Value::Null;
    checked(&grid, t, &mut d)
        .ok()
        .filter(|c| integrity(c, &d) && complete(c, t))
}
/// 按原始行重建一个数据格内的数值文字，使用单元格相同的方向判定。
fn content(g: &[&Glyph], em: f64) -> Option<String> {
    Some(cell::parts(g, em, None)?.into_iter().map(|v| v.0).collect())
}
/// 首列居中且后续各列在完全相同的行上含值，方可拆成多个子记录。
fn split(
    cells: &[Cell],
    index: &HashMap<usize, &Glyph>,
    em: f64,
) -> Option<(Vec<String>, Vec<f64>)> {
    let [_, top, _, bottom] = cells.first()?.bbox;
    if bottom - top < 2.3 * em {
        return None;
    }
    let mut columns = vec![];
    for cell in cells {
        let mut lines = BTreeMap::<usize, Vec<&Glyph>>::new();
        for id in &cell.source_char_indices {
            let g = *index.get(id)?;
            if g.writing_angle != Some(0) {
                return None;
            }
            lines.entry(g.visual_row).or_default().push(g);
        }
        columns.push(lines)
    }
    let [stub, first, remaining @ ..] = columns.as_slice() else {
        return None;
    };
    if stub.len() != 1 || first.len() < 2 || remaining.iter().any(|m| m.keys().ne(first.keys())) {
        return None;
    }
    let keys = first
        .values()
        .map(|v| Some(content(v, em)?.trim_matches(ucd::is_space).to_owned()))
        .collect::<Option<Vec<_>>>()?;
    if keys.iter().collect::<HashSet<_>>().len() != keys.len()
        || keys.iter().any(String::is_empty)
        || remaining.len() < 2 && !keys.iter().all(|k| numeric::value(k))
    {
        return None;
    }
    for line in remaining.iter().flat_map(|m| m.values()) {
        if !numeric::value(&content(line, em)?) {
            return None;
        }
    }
    let bounds = first
        .keys()
        .map(|id| {
            union(
                columns[1..]
                    .iter()
                    .flat_map(|c| c[id].iter().map(|g| g.bbox)),
            )
        })
        .collect::<Vec<_>>();
    let (a, b) = (geo::center(bounds[0])[1], geo::center(*bounds.last()?)[1]);
    let center = median(
        stub.values()
            .flatten()
            .map(|g| geo::center(g.bbox)[1])
            .collect(),
    );
    let tol = (0.15 * em).max(0.6);
    if !(a < center && center < b)
        || (center - (a + b) / 2.).abs() > tol
        || (center - (top + bottom) / 2.).abs() > tol
        || bounds.windows(2).any(|p| p[0][3] >= p[1][1])
    {
        return None;
    }
    let mut y = vec![top];
    y.extend(bounds.windows(2).map(|p| (p[0][3] + p[1][1]) / 2.));
    y.push(bottom);
    Some((keys, y))
}
impl Candidate {
    /// 细分既有网格时沿用该来源的证据、支持率和稳定度。
    pub(super) fn refine(&self, rows: usize, cols: usize, specs: Vec<Spec>) -> Grid {
        let mut g = Grid::new(&self.source, rows, cols, specs);
        g.structure_support = self.structure_support;
        g.row_stability = self.row_stability;
        g.column_stability = self.column_stability;
        g.issues.clone_from(&self.issues);
        g.use_grid_index = true;
        g
    }
    /// 获取全部来源原字的格位置，用于验证新格可无损映回旧格。
    pub(super) fn owners<T: Copy>(
        &self,
        mut position: impl FnMut(usize, &Cell) -> T,
    ) -> HashMap<usize, T> {
        let mut out = HashMap::new();
        for (i, c) in self.cells.iter().enumerate() {
            let owner = position(i, c);
            out.extend(c.source_char_indices.iter().map(|&id| (id, owner)))
        }
        out
    }
}
/// 按完整横线重新分带时不允许字形改变列归属。
fn restore(c: &Candidate, t: &Text, lines: &[f64], h: f64, tol: f64) -> Option<Candidate> {
    let mut y = clusters(lines.iter().copied().filter(|&p| p >= 0. && p <= h), tol)
        .into_iter()
        .map(|v| v.0)
        .collect::<Vec<_>>();
    if y.len() < 4 || y[0] > tol || h - y.last()? > tol {
        return None;
    }
    y[0] = 0.;
    *y.last_mut()? = h;
    let first = c.cells.get(..c.cols)?;
    let x = first
        .iter()
        .map(|v| v.bbox[0])
        .chain([first.last()?.bbox[2]])
        .collect::<Vec<_>>();
    if c.cells
        .iter()
        .any(|v| v.bbox[0] != x[v.col] || v.bbox[2] != x[v.col + 1])
    {
        return None;
    }
    let mut diag = grid::Diagnostic::default();
    let grouped = c
        .refine(y.len() - 1, c.cols, atomic(&x, &y))
        .evaluate(t, &mut diag)?;
    (grouped.text_capture == 1.
        && diag.ambiguity == Some(0.)
        && c.owners(|_, v| v.col) == grouped.owners(|_, v| v.col))
    .then_some(grouped)
}
/// 至少三个连续带具有相同的子记录键，才允许在原首列下生成跨行规格。
pub(super) fn repeated(r: Region, t: &Text, original: &Candidate) -> Option<Candidate> {
    let c = original;
    if c.rows < 4
        || c.cols < 3
        || t.rows.len() < c.rows + 3
        || c.text_capture < 1.
        || c.cells.iter().any(|v| v.rowspan != 1 || v.colspan != 1)
    {
        return None;
    }
    let [w, h] = r.size();
    let tol = (0.12 * t.median_glyph_height).max(0.6);
    let lines = unique(
        r.rules()
            .into_iter()
            .filter(|l| !l.vertical && l.start <= 0.05 * w && l.end >= 0.95 * w)
            .map(|l| l.pos),
    );
    if lines.len() < 4 {
        return None;
    }
    let restored = if c.issues.iter().any(|s| s == "evidence=rule_band") {
        Some(restore(c, t, &lines, h, tol)?)
    } else {
        None
    };
    let c = restored.as_ref().unwrap_or(original);
    let glyphs = t.glyphs.iter().map(|g| (g.source_index, g)).collect();
    let bands = c.cells.chunk_by(|a, b| a.row == b.row).collect::<Vec<_>>();
    let mut splits = BTreeMap::new();
    for (i, cells) in bands.iter().enumerate() {
        let b = cells[0].bbox;
        if [b[1], b[3]]
            .iter()
            .all(|v| lines.iter().any(|l| (l - v).abs() <= tol))
            && let Some(pair) = split(cells, &glyphs, t.median_glyph_height)
        {
            splits.insert(i, pair);
        }
    }
    let (&start, (keys, upper)) = splits.first_key_value()?;
    let (&end, (_, lower)) = splits.last_key_value()?;
    if splits.len() < 3
        || end - start + 1 != splits.len()
        || splits.values().any(|(v, _)| v != keys)
    {
        return None;
    }
    if restored.is_some() {
        let edges = |c: &Candidate| unique(c.cells.iter().flat_map(|v| [v.bbox[1], v.bbox[3]]));
        let (a, b) = (edges(original), edges(c));
        for (from, to) in [(&a, &b), (&b, &a)] {
            if from.iter().any(|&v| {
                (v < upper[0] - tol || v > lower[lower.len() - 1] + tol)
                    && to.iter().all(|p| (p - v).abs() > tol)
            }) {
                return None;
            }
        }
    }
    let mut specs = vec![];
    let mut old = vec![];
    for (i, cells) in bands.into_iter().enumerate() {
        let row = old.len();
        let stub = cells[0].bbox;
        let ends = [stub[1], stub[3]];
        let y = splits.get(&i).map_or(ends.as_slice(), |v| v.1.as_slice());
        old.extend(std::iter::repeat_n(i, y.len() - 1));
        specs.push(Spec::new(row, 0, y.len() - 1, 1, stub));
        for (j, p) in y.windows(2).enumerate() {
            for v in &cells[1..] {
                specs.push(Spec::new(
                    row + j,
                    v.col,
                    1,
                    1,
                    [v.bbox[0], p[0], v.bbox[2], p[1]],
                ))
            }
        }
    }
    let mut g = c.refine(old.len(), c.cols, specs);
    g.issues.push("evidence=repeated_body_bands".into());
    g.align_rowspans = true;
    let mut d = grid::Diagnostic::default();
    let next = g.evaluate(t, &mut d)?;
    (next.text_capture == 1.
        && next.order_consistency == 1.
        && d.ambiguity == Some(0.)
        && c.owners(|_, v| (v.row, v.col)) == next.owners(|_, v| (old[v.row], v.col)))
    .then_some(next)
}
