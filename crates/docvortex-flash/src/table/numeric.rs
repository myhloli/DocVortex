//! 具有固定数据列的数值记录。列空隙和表头分组须能由原始图元证明。
use super::*;
/// 数字、区间、百分数、数量级和实验中的对勾状态。
pub(crate) fn value(s: &str) -> bool {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A(?:[<>≤≥+-]?\d[\d.,\s\x1c-\x1f–—/+-]*(?:%|[kKmMbB])?|[O✓✔✗✘×])\z").unwrap()
    });
    NUMBER.is_match(s.trim_matches(ucd::is_space))
}
/// 在所有选定的正文与表头行中找共同的最大无字空隙。
fn gutter(t: &Text, first: usize, lo: f64, hi: f64) -> Option<f64> {
    let mut intervals = t
        .glyphs
        .iter()
        .filter(|g| g.visual_row >= first && g.bbox[2] > lo && g.bbox[0] < hi)
        .map(|g| (g.bbox[0].max(lo), g.bbox[2].min(hi)))
        .collect::<Vec<_>>();
    intervals.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let (mut cursor, mut best) = (lo, (lo, lo));
    for (a, b) in intervals.into_iter().chain([(hi, hi)]) {
        if a - cursor > best.1 - best.0 {
            best = (cursor, a)
        }
        cursor = cursor.max(b)
    }
    (best.1 - best.0 >= (0.08 * t.median_glyph_height).max(0.6)).then_some((best.0 + best.1) / 2.)
}
/// 表头底色矩形必须与首行词元一一对应，连续边界允许一点以内的绘制偏差。
fn filled(r: Region, t: &Text, n: usize) -> Option<Vec<f64>> {
    let first = &t.rows[0];
    let mut boxes = r
        .page
        .rectangles
        .iter()
        .filter(|v| v.fill_visible && v.segment_count == 5)
        .filter_map(|v| r.local(v.bbox, 0.))
        .filter(|&b| {
            b[1] <= first.bbox[1] && b[3] >= first.bbox[3] && height(b) > t.median_glyph_height
        })
        .collect::<Vec<_>>();
    boxes.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if boxes.len() != n
        || boxes.windows(2).any(|p| {
            (p[0][2] - p[1][0]).abs() > 1.
                || (p[0][1] - p[1][1]).abs() > 1.
                || (p[0][3] - p[1][3]).abs() > 1.
        })
    {
        return None;
    }
    let mut x = vec![0.];
    x.extend(boxes[..n - 1].iter().map(|v| v[2]));
    x.push(r.size()[0]);
    (first.tokens.len() <= n
        && first
            .tokens
            .iter()
            .zip(x.windows(2))
            .all(|(v, p)| p[0] <= v.bbox[0] && v.bbox[2] <= p[1]))
    .then_some(x)
}
/// 每个正文字形须完整落入唯一列，首列以外的内容重新按横向拼接并验证数值。
fn validate(t: &Text, first: usize, x: &[f64]) -> Choice<()> {
    let glyphs = t.index();
    for row in &t.rows[first..] {
        let mut columns = vec![vec![]; x.len() - 1];
        for id in &row.glyph_ids {
            let g = glyphs[id];
            let mut owners = x
                .windows(2)
                .enumerate()
                .filter(|(_, p)| p[0] <= g.bbox[0] && g.bbox[2] <= p[1]);
            let (i, _) = owners.next().ok_or("body_glyph_split")?;
            if owners.next().is_some() {
                return Err("body_glyph_split");
            }
            columns[i].push(g)
        }
        if columns.iter().any(Vec::is_empty) {
            return Err("body_occupancy");
        }
        for column in &mut columns[1..] {
            column.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
            if !value(&column.iter().map(|g| g.text.as_str()).collect::<String>()) {
                return Err("body_occupancy");
            }
        }
    }
    Ok(())
}
/// 三层表头的中层分组横线需连续、唯一覆盖除首列外的全部叶子列。
fn header_groups(
    t: &Text,
    x: &[f64],
    centers: &[f64],
    lines: &[Rule],
    tol: f64,
) -> Choice<Vec<(usize, usize)>> {
    let mut groups = vec![];
    for v in &t.rows[1].tokens {
        if v.bbox[2] < x[1] {
            continue;
        }
        let mut hits = lines.iter().filter(|l| {
            v.bbox[3] < l.pos
                && l.pos < t.rows[2].bbox[1]
                && l.start <= v.bbox[0]
                && v.bbox[2] <= l.end
        });
        let l = hits.next().ok_or("group_rules")?;
        if hits.next().is_some() {
            return Err("group_rules");
        }
        let cols = (1..centers.len())
            .filter(|&i| l.start - tol <= centers[i] && centers[i] <= l.end + tol)
            .collect::<Vec<_>>();
        if cols.is_empty() || cols[cols.len() - 1] + 1 - cols[0] != cols.len() {
            return Err("repeated_data_rows");
        }
        groups.push((cols[0], cols[0] + cols.len()))
    }
    groups.sort_unstable();
    if groups.iter().flat_map(|&(a, b)| a..b).ne(1..centers.len())
        || t.glyphs
            .iter()
            .any(|g| matches!(g.visual_row, 0 | 2) && g.bbox[0] < x[1])
    {
        return Err("repeated_data_rows");
    }
    Ok(groups)
}
/// 重复的数值正文可证明完整的列数和横向表头，使用原字再次核验单元文本。
fn build(r: Region, t: &Text, d: &mut Value) -> Choice<Candidate> {
    const ROWS: &str = "repeated_data_rows";
    let mut dense = t
        .rows
        .iter()
        .filter(|r| r.tokens.len() >= 2 && r.tokens[1..].iter().all(|t| value(&t.text)))
        .collect::<Vec<_>>();
    let (n, count) = mode(dense.iter().map(|r| r.tokens.len())).ok_or(ROWS)?;
    if count < 3 || n > 20 {
        return Err(ROWS);
    }
    dense.retain(|r| r.tokens.len() == n);
    let first = dense[0].row_index;
    if !(1..=3).contains(&first) || t.rows.len() < first + 3 {
        return Err(ROWS);
    }
    let [w, h] = r.size();
    let lines = r
        .rules()
        .into_iter()
        .filter(|l| !l.vertical)
        .collect::<Vec<_>>();
    let tol = (0.12 * t.median_glyph_height).max(0.6);
    let fill = filled(r, t, n);
    if fill.is_none()
        && (!lines
            .iter()
            .any(|l| l.length() >= 0.9 * w && l.pos < 3. * tol)
            || !lines
                .iter()
                .any(|l| l.length() >= 0.9 * w && l.pos > h - 3. * tol))
    {
        return Err("physical_boundary");
    }
    let centers = (0..n)
        .map(|i| {
            median(
                dense
                    .iter()
                    .map(|r| geo::center(r.tokens[i].bbox)[0])
                    .collect(),
            )
        })
        .collect::<Vec<_>>();
    if centers
        .windows(2)
        .any(|p| p[1] - p[0] < 2. * t.median_glyph_width)
    {
        return Err(ROWS);
    }
    let grouped = first == 3 && t.rows[0].tokens.len() == 1 && t.rows[2].tokens.len() == n - 1;
    let x = if let Some(v) = fill {
        v
    } else {
        let mut x = vec![0.];
        for i in 1..n {
            let lower = dense
                .iter()
                .map(|r| r.tokens[i - 1].bbox[2])
                .fold(f64::NEG_INFINITY, f64::max);
            let upper = dense
                .iter()
                .map(|r| r.tokens[i].bbox[0])
                .fold(f64::INFINITY, f64::min);
            x.push(gutter(t, if grouped { 2 } else { 0 }, lower, upper).ok_or("shared_gutter")?)
        }
        x.push(w);
        x
    };
    validate(t, first, &x)?;
    let mut y = vec![0.];
    y.extend(
        t.rows
            .windows(2)
            .map(|p| grid::sum([p[0].bbox[1], p[0].bbox[3], p[1].bbox[1], p[1].bbox[3]]) / 4.),
    );
    y.push(h);
    let specs = if grouped {
        let groups = header_groups(t, &x, &centers, &lines, tol)?;
        let mut specs = vec![spec(&x, &y, 0, 0, 3, 1), spec(&x, &y, 0, 1, 1, n)];
        specs.extend(groups.into_iter().map(|(a, b)| spec(&x, &y, 1, a, 2, b)));
        for i in 2..t.rows.len() {
            specs.extend((usize::from(i == 2)..n).map(|j| spec(&x, &y, i, j, i + 1, j + 1)))
        }
        specs
    } else {
        atomic(&x, &y)
    };
    let mut by_row = vec![vec![]; t.rows.len()];
    for g in &t.glyphs {
        by_row[g.visual_row].push(g.bbox)
    }
    for s in &specs {
        let (l, u) = (s.bbox[0], s.bbox[2]);
        if by_row[s.row..s.row + s.rowspan].iter().flatten().any(|&b| {
            let center = geo::center(b)[0];
            l < center && center < u && (b[0] < l || b[2] > u)
        }) {
            return Err("header_glyph_split");
        }
    }
    let mut grid = Grid::new("sparse_hybrid", t.rows.len(), n, specs);
    grid.issues = vec!["evidence=banded_numeric".into()];
    grid.use_grid_index = true;
    d["x_tracks"] = json!(x);
    let diag = &mut d["candidate_diagnostics"];
    let mut c = checked(&grid, t, diag)
        .ok()
        .filter(|c| {
            c.score >= 0.98
                && c.text_capture == 1.
                && diag["ambiguous_glyph_ratio"].as_f64() == Some(0.)
        })
        .ok_or("verified_integrity")?;
    sparse::restore(r, &mut c, Some(first))?;
    Ok(c)
}
/// 返回诊断中的第一项失败条件，同时供选优和独立回放使用。
pub(super) fn banded(r: Region, t: &Text, d: &mut Value) -> Option<Candidate> {
    d["evidence"] = json!("banded_numeric");
    let out = build(r, t, d);
    d["first_rejection_gate"] = json!(out.as_ref().err());
    out.ok()
}
/// 三列数据中，两列数值之间反复居中的共享值可合并为跨列单元格。
pub(super) fn centered(r: Region, t: &Text) -> Option<Candidate> {
    static SCIENTIFIC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A[+−-]?\d+(?:\.\d+)?[Ee][+−-]?\d+\z").unwrap());
    if t.rows.len() < 6 || r.page.drawing_lines.len() < 4 {
        return None;
    }
    let [w, h] = r.size();
    let em = t.median_glyph_height;
    let rules = r.rules();
    let mut rails = rules.iter().filter(|l| !l.vertical).collect::<Vec<_>>();
    rails.sort_by(|a, b| a.pos.total_cmp(&b.pos));
    if rails.len() != 3
        || rails[0].pos > 0.4 * em
        || h - rails[2].pos > 0.4 * em
        || rails.iter().any(|l| l.length() < 0.93 * w)
    {
        return None;
    }
    let (head, body) = t.rows.split_first()?;
    let edge = rails[1].pos;
    if head.tokens.len() != 3
        || head.bbox[3] > edge
        || edge > body[0].bbox[1]
        || body.last()?.bbox[3] > rails[2].pos
        || body.iter().any(|row| !matches!(row.tokens.len(), 2 | 3))
    {
        return None;
    }
    let full = body
        .iter()
        .filter(|r| r.tokens.len() == 3)
        .collect::<Vec<_>>();
    if full.len() < 3
        || body.len() - full.len() < 2
        || full
            .iter()
            .flat_map(|r| &r.tokens[1..])
            .any(|t| !value(&t.text) && !SCIENTIFIC.is_match(&t.text))
    {
        return None;
    }
    let center = |row: &Row, col: usize| geo::center(row.tokens[col].bbox)[0];
    let anchor = |i: usize| median(full.iter().map(|r| center(r, i)).collect());
    let (l, u) = (anchor(1), anchor(2));
    let split = (l + u) / 2.;
    let tol = 0.18 * em;
    if u - l < 2. * em
        || full
            .iter()
            .copied()
            .chain([head])
            .any(|r| (center(r, 1) - l).abs() > tol || (center(r, 2) - u).abs() > tol)
    {
        return None;
    }
    let low = t
        .rows
        .iter()
        .map(|r| r.tokens[0].bbox[2])
        .reduce(f64::max)?;
    let high = t
        .rows
        .iter()
        .map(|r| r.tokens[1].bbox[0])
        .reduce(f64::min)?;
    let (a, b) = (body[0].bbox[1], body.last()?.bbox[3]);
    let mut stubs = rules.iter().filter(|v| {
        v.vertical && low < v.pos && v.pos < high && b.min(v.end) - a.max(v.start) >= 0.8 * (b - a)
    });
    let stub = stubs.next()?.pos;
    if stubs.next().is_some() {
        return None;
    }
    let mut shared = HashSet::new();
    let mut wide = false;
    for row in body.iter().filter(|r| r.tokens.len() == 2) {
        let token = row.tokens[1].bbox;
        let cx = geo::center(token)[0];
        if (cx - split).abs() <= tol {
            if rules.iter().any(|v| {
                v.vertical && l < v.pos && v.pos < u && v.start < row.bbox[3] && row.bbox[1] < v.end
            }) {
                return None;
            }
            shared.insert(row.row_index);
            wide |= token[0] < split - em && split + em < token[2];
        } else if !((cx - l).abs() <= tol && token[2] <= split
            || (cx - u).abs() <= tol && token[0] >= split)
        {
            return None;
        }
    }
    if shared.len() < 2 || !wide {
        return None;
    }
    let x = [0., stub, split, w];
    let mut y = vec![0., edge];
    for p in body.windows(2) {
        if p[0].bbox[3] > p[1].bbox[1] {
            return None;
        }
        y.push((p[0].bbox[3] + p[1].bbox[1]) / 2.)
    }
    y.push(h);
    let mut specs = vec![];
    for i in 0..t.rows.len() {
        specs.push(spec(&x, &y, i, 0, i + 1, 1));
        if shared.contains(&i) {
            specs.push(spec(&x, &y, i, 1, i + 1, 3))
        } else {
            specs.extend((1..3).map(|j| spec(&x, &y, i, j, i + 1, j + 1)))
        }
    }
    grid::full(specs, t, "centered_body_values", false)
}
