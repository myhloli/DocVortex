//! 由全宽横线夹出的单词元分组行，不将组标题混入叶子列锚。
use super::*;
/// 复制数据行视图，只重编号视觉行，字符与词元继续引用原始索引。
fn select(t: &Text, groups: &BTreeMap<usize, (f64, f64)>) -> Text {
    let mut map = HashMap::new();
    let mut rows = vec![];
    for r in &t.rows {
        if r.row_index != 0 && !groups.contains_key(&r.row_index) {
            map.insert(r.row_index, rows.len());
            rows.push(Row {
                row_index: rows.len(),
                ..r.clone()
            })
        }
    }
    let glyphs = t
        .glyphs
        .iter()
        .filter_map(|g| {
            Some(Glyph {
                visual_row: *map.get(&g.visual_row)?,
                ..g.clone()
            })
        })
        .collect();
    Text {
        rows,
        glyphs,
        median_glyph_height: t.median_glyph_height,
        median_glyph_width: t.median_glyph_width,
    }
}
/// 分组行需要独立物理带；所有数据行只能缺少首列，标题不允许切词。
pub(super) fn build(r: Region, t: &Text, d: &mut Value) -> Choice<Candidate> {
    let [w, h] = r.size();
    let rules = r.rules();
    let tol = (0.1 * t.median_glyph_height).max(0.5);
    let rails = clusters(
        rules
            .iter()
            .filter(|l| {
                !l.vertical && l.length() >= 0.9 * w && -3. * tol <= l.pos && l.pos <= h + 3. * tol
            })
            .map(|l| l.pos),
        tol,
    )
    .into_iter()
    .map(|g| g.0)
    .collect::<Vec<_>>();
    if rails.len() < 4 || rails[0] > 3. * tol {
        return Err("group_bands");
    }
    let mut groups = BTreeMap::new();
    for p in rails.windows(2) {
        let (a, b) = (p[0], p[1]);
        let mut members = t.rows.iter().filter(|r| {
            let v = geo::center(r.bbox)[1];
            a < v && v < b
        });
        let Some(row) = members.next() else { continue };
        if members.next().is_some() || row.row_index == 0 || row.tokens.len() != 1 {
            continue;
        }
        if row.bbox[1] < a - tol
            || row.bbox[3] > b + tol
            || rules.iter().any(|l| {
                l.vertical && tol < l.pos && l.pos < w - tol && b.min(l.end) - a.max(l.start) > tol
            })
        {
            return Err("group_bands");
        }
        groups.insert(row.row_index, (a, b));
    }
    if groups.len() < 2 || !groups.contains_key(&1) {
        return Err("group_bands");
    }
    if formula(t, -1.) {
        return Err("overlapping_formula_rows");
    }
    let ids = groups.keys().copied().collect::<Vec<_>>();
    if ids
        .iter()
        .zip(ids[1..].iter().copied().chain([t.rows.len()]))
        .any(|(&a, b)| b - a < 2)
    {
        return Err("group_bands");
    }
    let data = select(t, &groups);
    let cols = target(&data).filter(|&n| n >= 3).ok_or("column_count")?;
    let x = text_tracks(&data, w, cols).ok_or("column_tracks")?;
    d["x_tracks"] = json!(x);
    d["group_rows"] = json!(ids);
    let valid = |v: &HashSet<usize>| v.len() == cols || v.len() == cols - 1 && !v.contains(&0);
    if occupancy(&data, &x)
        .iter()
        .zip(&data.rows)
        .any(|(v, r)| !valid(v) || r.tokens.len() != v.len())
    {
        return Err("data_occupancy");
    }
    if !valid(&occupancy(t, &x)[0]) {
        return Err("header_occupancy");
    }
    let margin = (0.03 * t.median_glyph_width).max(0.15);
    if t.rows[0].tokens.iter().any(|v| {
        x[1..cols]
            .iter()
            .any(|&p| v.bbox[0] + margin < p && p < v.bbox[2] - margin)
    }) {
        return Err("header_token_split");
    }
    if !gutters(&data, &x, &BTreeSet::new(), -1., d) {
        return Err("gutter_support");
    }
    let mut y = vec![0.];
    for p in t.rows.windows(2) {
        let (a, b) = (p[0].bbox, p[1].bbox);
        let edge = groups
            .get(&p[1].row_index)
            .map(|v| v.0)
            .or_else(|| groups.get(&p[0].row_index).map(|v| v.1));
        if edge.is_some_and(|v| v < a[3] - tol || v > b[1] + tol) {
            return Err("row_boundary");
        }
        y.push(edge.unwrap_or_else(|| grid::sum([a[1], a[3], b[1], b[3]]) / 4.))
    }
    y.push(h);
    let mut specs = vec![];
    for i in 0..t.rows.len() {
        if groups.contains_key(&i) {
            specs.push(spec(&x, &y, i, 0, i + 1, cols))
        } else {
            specs.extend((0..cols).map(|j| spec(&x, &y, i, j, i + 1, j + 1)))
        }
    }
    let mut grid = Grid::new("sparse_multiline", t.rows.len(), cols, specs);
    grid.issues = vec![
        "evidence=grouped_rule_band".into(),
        format!(
            "group_rows={}",
            ids.iter()
                .map(usize::to_string)
                .collect::<Vec<_>>()
                .join(",")
        ),
    ];
    grid.use_grid_index = true;
    let diag = &mut d["candidate_diagnostics"];
    let mut c = checked(&grid, t, diag)
        .ok()
        .filter(|v| integrity(v, diag) && diag["token_split_count"] == 0)
        .ok_or("verified_integrity")?;
    sparse::restore(r, &mut c, None)?;
    d["grid"] = json!({"rows":c.rows,"cols":cols});
    Ok(c)
}
