//! 完整边框表格。短横边只有在重复的值列、可辨识表头和绘制方式共同支持时才成立。
use super::*;
/// 取点在轨道中的半开区间编号，最后一根轨道以外不属于任何单元。
fn locate(values: &[f64], x: f64) -> Option<usize> {
    let next = values.partition_point(|v| *v <= x);
    (next < values.len()).then_some(next)?.checked_sub(1)
}
/// 单个宽字符或至少两个字母可以证明表内存在词语。
fn word(text: &str) -> bool {
    let mut letters = 0;
    for c in text.chars().filter(|&c| ucd::is_alpha(c)) {
        letters += 1;
        if letters >= 2 || ucd::is_wide(c) {
            return true;
        }
    }
    false
}
/// 排除色块、图例以及稀疏单元内的自由绘图，保留具备多列数据的窄表。
fn narrow(rows: &[Row], xs: &[f64], g: &[Rule], paths: &[PdfPathInfo]) -> bool {
    let ys = g.iter().map(Rule::y).collect::<Vec<_>>();
    let mut cells = HashMap::<(usize, usize), String>::new();
    for r in rows {
        if let Some(i) = locate(&ys, r.center) {
            for f in &r.fragments {
                if let Some(j) = locate(xs, cx(f.b)) {
                    cells
                        .entry((i, j))
                        .or_default()
                        .push_str(f.line.text.trim_matches(ucd::is_space))
                }
            }
        }
    }
    let mut header = [0; 2];
    let mut body = HashMap::<usize, usize>::new();
    for (&(r, _), text) in &cells {
        let known = word(text);
        if r < 2 && known {
            header[r] += 1
        }
        if r != 0 && (known || text.chars().any(ucd::is_digit)) {
            *body.entry(r).or_default() += 1
        }
    }
    if body.values().filter(|&&n| n >= 2).count() < 2
        && (!header.iter().any(|&n| n >= 2) || body.len() < 3)
    {
        return false;
    }
    let mut colors = HashMap::new();
    let mut shapes = HashSet::new();
    let mut sparse_paint = false;
    for p in paths {
        let b = p.bbox;
        let (Some(i), Some(j)) = (locate(&ys, cy(b)), locate(xs, cx(b))) else {
            continue;
        };
        if i == 0 {
            continue;
        }
        let t = 0.12 * (xs[j + 1] - xs[j]).min(ys[i + 1] - ys[i]);
        if width(b) <= t
            || height(b) <= t
            || b[0] < xs[j] - t
            || b[2] > xs[j + 1] + t
            || b[1] < ys[i] - t
            || b[3] > ys[i + 1] + t
        {
            continue;
        }
        let sparse = cells.get(&(i, j)).is_none_or(|s| {
            s.chars()
                .filter(|&c| ucd::is_alpha(c) || ucd::is_numeric(c))
                .take(2)
                .count()
                < 2
        });
        if p.fill_visible
            && !p.rectangle_bboxes.is_empty()
            && let Some([r, g, b, _]) = p.fill_rgba
        {
            if [r, g, b] != [255; 3] {
                colors.insert((i, j), [r, g, b]);
                sparse_paint |= sparse
            }
        } else if sparse {
            shapes.insert((i, j));
        }
    }
    if shapes.len() >= 2 {
        return false;
    }
    if !sparse_paint || colors.len() < 2 {
        return true;
    }
    let mut patterns = HashSet::new();
    for i in 2..ys.len() - 1 {
        let mut row = Vec::with_capacity(xs.len() - 1);
        for j in 0..xs.len() - 1 {
            row.push(colors.get(&(i, j)).copied())
        }
        if row[0].is_some()
            && row.iter().all(|x| x == &row[0])
            && (0..xs.len() - 1).any(|j| cells.get(&(i, j)).is_some_and(|s| word(s)))
        {
            continue;
        }
        patterns.insert(row);
    }
    patterns.len() <= 1 || patterns.iter().all(|p| p.iter().all(|x| x == &p[0]))
}
/// 单行稀疏数据仅在物理相邻页且前方无正文、图形或签章时延用上一张表的列轨。
fn continues(s: &Source, v: &View, b: Box4, xs: &[f64], excluded: &[Box4]) -> bool {
    let Some(prev) = &s.roles.previous else {
        return false;
    };
    if prev.page_index.checked_add(1) != Some(s.page_index)
        || prev.angle != v.angle
        || prev.positions.len() != xs.len()
    {
        return false;
    }
    let w = v.size()[0];
    let t = 2f64.max(0.25 * v.em);
    let tol = prev.tolerance.max(t / w);
    if xs
        .iter()
        .zip(&prev.positions)
        .any(|(x, y)| (x / w - y).abs() > tol)
    {
        return false;
    }
    let o = &s.snap.objects;
    !v.rows.iter().any(|r| r.bbox[3] < b[1] - t)
        && !excluded
            .iter()
            .chain(&s.images)
            .chain(&o.signature_bboxes)
            .chain(&o.form_bboxes)
            .any(|&p| geo::rotate(p, s.size, v.angle)[3] < b[1] - t)
}
/// 在标准连通分量之外补充短边封闭网格，长短两类都必须有足够的纵向支撑。
pub(super) fn build(
    s: &Source,
    v: &View,
    local: &[Box4],
    excluded: &[Box4],
    groups: &[Vec<Rule>],
) -> Vec<Candidate> {
    let em = v.em;
    let min = 40f64.max(10. * em);
    let mut extra = vec![];
    if v.angle == 0
        && v.axes
            .iter()
            .filter(|r| r.orientation == Orientation::Vertical)
            .take(3)
            .count()
            >= 3
    {
        let short = v
            .axes
            .iter()
            .copied()
            .filter(|r| {
                r.orientation == Orientation::Horizontal && (3. * em..min).contains(&width(r.bbox))
            })
            .collect::<Vec<_>>();
        if short.len() >= 4 {
            let gs = rules::long_rules(&short, em, Some(0.), Some(1f64.max(0.25 * em)));
            extra = rules::split(&gs, &v.axes, em, 4)
        }
    }
    let mut out = vec![];
    let tol = 2f64.max(0.25 * em);
    for g in groups.iter().chain(&extra) {
        let b = union(g.iter().map(|r| r.bbox)).unwrap();
        if local.iter().any(|&p| geo::overlap(b, p, true) >= 0.5) {
            continue;
        }
        let rows = bands::inside(&v.rows, b, local);
        if rows.is_empty() {
            continue;
        }
        let xs = rules::tracks(g, &v.axes, em);
        if xs.len() < 2 || (xs[0] - b[0]).abs() > tol || (xs.last().unwrap() - b[2]).abs() > tol {
            continue;
        }
        if width(b) < min
            && (xs.len() < 3 || rows.len() < 3 || !narrow(&rows, &xs, g, &s.snap.paths))
        {
            continue;
        }
        if g.len() == 2
            && (xs.len() < 3
                || rules::occupied(rows.iter(), &xs) < 2 && !continues(s, v, b, &xs, excluded))
        {
            continue;
        }
        let boundary = geo::union_pair(g[0].bbox, g.last().unwrap().bbox);
        out.push(notes::expand(
            v,
            boundary,
            &rows,
            v.caption(b),
            &notes::Notes::new(v, boundary),
            (100 + g.len() + xs.len()) as f64,
        ))
    }
    out
}
