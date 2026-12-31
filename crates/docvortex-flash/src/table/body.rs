//! 从正文重复对齐的词元和表头分隔恢复稀疏正文网格。
use super::*;
pub(super) type Slots<'a> = BTreeMap<usize, &'a Token>;
/// 每列至多一个词元，词元外沿不超过列界四分之一点。
pub(super) fn slots<'a>(r: &'a Row, x: &[f64]) -> Option<Slots<'a>> {
    let mut out = BTreeMap::new();
    for v in &r.tokens {
        let idx = x
            .partition_point(|&p| p <= geo::center(v.bbox)[0])
            .checked_sub(1)?;
        if idx + 1 >= x.len()
            || v.bbox[0] < x[idx] - 0.25
            || v.bbox[2] > x[idx + 1] + 0.25
            || out.insert(idx, v).is_some()
        {
            return None;
        }
    }
    Some(out)
}
/// 并排段落若每列独立换行且只在末尾收句，不能解释为多行表。
pub(super) fn prose(rows: &[Slots], cols: usize, em: f64) -> bool {
    if rows.is_empty() || rows.iter().any(|s| s.len() != cols) {
        return false;
    }
    (0..cols).all(|i| {
        let mut left = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        for (j, row) in rows.iter().enumerate() {
            let v = row[&i];
            if v.text.ends_with(['.', '!', '?', '。', '！', '？']) != (j + 1 == rows.len())
                || width(v.bbox) < 3. * em
                || !v.text.chars().any(ucd::is_alpha)
            {
                return false;
            }
            left = left.min(v.bbox[0]);
            right = right.max(v.bbox[0])
        }
        right - left <= 0.35 * em
    })
}
/// 行锚必须有三次以上重复，并在左、中、右三种对齐方式中至少满足一种。
fn anchors(rows: &[Slots], cols: usize, em: f64) -> Option<Vec<usize>> {
    let min = 2.max((13 * cols).div_ceil(20));
    let ids = rows
        .iter()
        .enumerate()
        .filter_map(|(i, row)| (row.len() >= min).then_some(i))
        .collect::<Vec<_>>();
    if ids.len() < 3 || ids.iter().filter(|&&i| rows[i].len() == cols).count() < 2 {
        return None;
    }
    for i in 0..cols {
        let boxes = ids
            .iter()
            .filter_map(|j| rows[*j].get(&i).map(|v| v.bbox))
            .collect::<Vec<_>>();
        if boxes.len() < 2.max((ids.len() * 9).div_ceil(20)) {
            return None;
        }
        if !(0..3).any(|j| {
            let axis = boxes
                .iter()
                .map(|&b| [b[0], b[2], geo::center(b)[0]][j])
                .collect::<Vec<_>>();
            let center = median(axis.clone());
            axis.iter()
                .filter(|&&v| (v - center).abs() <= 0.35 * em)
                .count()
                * 4
                >= boxes.len() * 3
        }) {
            return None;
        }
    }
    Some(ids)
}
/// 仅一列有字的续行必须有明确最近锚点，不能越过已绘制横线。
fn anchored(rows: &[&Row], v: &[Slots], cols: usize, rails: &[f64], em: f64) -> Option<Vec<f64>> {
    if rails.is_empty() && prose(v, cols, em) {
        return None;
    }
    let ids = anchors(v, cols, em)?;
    let mut bounds = ids.iter().map(|&i| rows[i].bbox).collect::<Vec<_>>();
    let cy = |i: usize| geo::center(rows[i].bbox)[1];
    for (i, row) in v.iter().enumerate() {
        let Err(at) = ids.binary_search(&i) else {
            continue;
        };
        if row.len() != 1 {
            return None;
        }
        let mut distances = (at.saturating_sub(2)..ids.len().min(at + 2))
            .map(|k| ((cy(i) - cy(ids[k])).abs(), k))
            .collect::<Vec<_>>();
        distances.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let (dist, k) = distances[0];
        if dist > 1.2 * em || dist >= 0.85 * distances[1].0 {
            return None;
        }
        let (a, b) = (cy(i), cy(ids[k]));
        if rails.iter().any(|&v| a.min(b) < v && v < a.max(b)) {
            return None;
        }
        bounds[k] = geo::union_pair(bounds[k], rows[i].bbox)
    }
    let mut edges = vec![];
    for p in bounds.windows(2) {
        let (a, b) = (p[0][3], p[1][1]);
        if b < a - 0.25 {
            return None;
        }
        let mut cuts = rails
            .iter()
            .copied()
            .filter(|&v| a - 0.25 <= v && v <= b + 0.25);
        edges.push(cuts.next().unwrap_or((a + b) / 2.));
        if cuts.next().is_some() {
            return None;
        }
    }
    rails.iter().all(|v| edges.contains(v)).then_some(edges)
}
/// 识别统计表每个数值行后跟随的括号误差行，要求主键唯一和中间列完全对应。
fn paired(rows: &[&Row], v: &[Slots], cols: usize, rails: &[f64]) -> Option<Vec<f64>> {
    static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\A[0-9]+(?:\.\d+)?\z").unwrap());
    static ERR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A\([\d\s\x1c-\x1f.±+−–-]+\)\z").unwrap());
    if !rails.is_empty() || cols < 4 || rows.len() < 6 || !rows.len().is_multiple_of(2) {
        return None;
    }
    let inner = &v[1];
    if inner.len() < 2 || inner.contains_key(&0) || inner.contains_key(&(cols - 1)) {
        return None;
    }
    let mut keys = HashSet::new();
    for [main, extra] in v.as_chunks::<2>().0 {
        if main.len() != cols || extra.keys().ne(inner.keys()) {
            return None;
        }
        let key = &main[&0].text;
        if !keys.insert(key)
            || !KEY.is_match(key)
            || !main[&(cols - 1)].text.chars().any(ucd::is_alpha)
            || !extra.values().all(|v| ERR.is_match(&v.text))
        {
            return None;
        }
    }
    if rows.windows(2).any(|p| p[0].bbox[3] > p[1].bbox[1]) {
        return None;
    }
    Some(
        rows[1..]
            .windows(2)
            .step_by(2)
            .map(|p| (p[0].bbox[3] + p[1].bbox[1]) / 2.)
            .collect(),
    )
}
/// 两层表头中贯穿上下的竖线界定列组，局部横线用于证明叶子列。
fn grouped(header: &[&Row], x: &[f64], rules: &[Rule], bottom: f64, em: f64) -> Option<Vec<Spec>> {
    let (a, b) = (header.first()?.bbox, header.last()?.bbox);
    if header.len() < 2 || a[3] >= b[1] {
        return None;
    }
    let cols = x.len() - 1;
    let mut cuts = vec![0, cols];
    for l in rules
        .iter()
        .filter(|l| l.vertical && l.start <= a[1] && l.end >= b[3])
    {
        let distance = |i: usize| (x[i] - l.pos).abs();
        let idx = (0..x.len()).min_by(|&i, &j| distance(i).total_cmp(&distance(j)))?;
        if distance(idx) > 0.4 * em {
            return None;
        }
        cuts.push(idx)
    }
    cuts.sort_unstable();
    cuts.dedup();
    if cuts.len() <= 2 || cuts.len() >= x.len() {
        return None;
    }
    let printed = rules
        .iter()
        .rev()
        .filter(|l| !l.vertical && a[3] <= l.pos && l.pos <= b[1] && l.length() >= 0.2 * x[cols])
        .max_by(|a, b| a.length().total_cmp(&b.length()));
    let mid = printed.map_or((a[3] + b[1]) / 2., |l| l.pos);
    let y = [0., mid, bottom];
    let mut specs = vec![];
    for p in cuts.windows(2) {
        let (l, r) = (p[0], p[1]);
        let g = header
            .iter()
            .flat_map(|r| &r.tokens)
            .filter(|v| (x[l]..=x[r]).contains(&geo::center(v.bbox)[0]))
            .collect::<Vec<_>>();
        if g.is_empty()
            || g.iter()
                .any(|v| v.bbox[0] < x[l] - 0.25 || v.bbox[2] > x[r] + 0.25)
        {
            return None;
        }
        if r == l + 1
            && (printed.is_none() && g.len() == 1
                || printed.is_some() && separator(rules, false, mid, x[l], x[r], 0.25 * em) <= 0.2)
        {
            specs.push(spec(x, &y, 0, l, 2, r));
            continue;
        }
        let mut lower = g.iter().filter(|v| v.bbox[1] >= mid).collect::<Vec<_>>();
        if g.iter().filter(|v| v.bbox[3] <= mid).count() != 1
            || lower.len() != r - l
            || g.len() != lower.len() + 1
        {
            return None;
        }
        specs.push(spec(x, &y, 0, l, 1, r));
        lower.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
        for (j, v) in (l..r).zip(lower) {
            if v.bbox[0] < x[j] - 0.25 || v.bbox[2] > x[j + 1] + 0.25 {
                return None;
            }
            specs.push(spec(x, &y, 1, j, 2, j + 1))
        }
    }
    Some(specs)
}
/// 由完整表头隔线和反复对齐的正文列验证含换行的表格。
pub(super) fn build(r: Region, t: &Text) -> Option<Candidate> {
    if t.rows.len() < 4 || r.page.drawing_lines.len() < 3 {
        return None;
    }
    let [w, h] = r.size();
    let rules = r.rules();
    let em = t.median_glyph_height;
    let tol = (0.15 * em).max(1.);
    let rails = unique(
        rules
            .iter()
            .filter(|l| !l.vertical && l.length() >= 0.95 * w)
            .map(|l| l.pos),
    );
    if rails.len() < 3 || rails[0] > tol || h - rails.last()? > tol {
        return None;
    }
    let edge = rails[1];
    let header = t
        .rows
        .iter()
        .filter(|r| r.bbox[3] <= edge + 0.25)
        .collect::<Vec<_>>();
    let rows = t
        .rows
        .iter()
        .filter(|r| r.bbox[1] >= edge - 0.25)
        .collect::<Vec<_>>();
    if !(1..=3).contains(&header.len()) || rows.len() + header.len() != t.rows.len() {
        return None;
    }
    let mut x = multi::columns(t, w, &rules, &multi::rectangles(r)).ok()?.x;
    let cols = x.len() - 1;
    let full = clusters(
        rules
            .iter()
            .filter(|l| {
                l.vertical && l.start <= tol && l.end >= h - tol && tol < l.pos && l.pos < w - tol
            })
            .map(|l| l.pos),
        tol,
    );
    if full.len() == cols - 1 {
        x[1..cols].iter_mut().zip(full).for_each(|(p, v)| *p = v.0)
    }
    let v = rows
        .iter()
        .map(|r| slots(r, &x))
        .collect::<Option<Vec<_>>>()?;
    let inner = &rails[2..rails.len() - 1];
    let cuts = anchored(&rows, &v, cols, inner, em).or_else(|| paired(&rows, &v, cols, inner))?;
    let verticals = rules
        .iter()
        .filter(|l| l.vertical && l.start <= tol && l.end >= edge - tol)
        .map(|l| l.pos)
        .collect::<Vec<_>>();
    let b = header[0].bbox;
    let title = header.len() == 1
        && header[0].tokens.len() == 1
        && ((b[0] + b[2] - w) / 2.).abs() < em
        && !verticals.iter().any(|&p| tol < p && p < w - tol);
    let (n, mut specs) = if let Some(cells) = grouped(&header, &x, &rules, edge, em) {
        (2, cells)
    } else if title {
        (1, vec![Spec::new(0, 0, 1, cols, [0., 0., w, edge])])
    } else {
        let top = header
            .iter()
            .map(|r| slots(r, &x))
            .collect::<Option<Vec<_>>>()?;
        if (0..cols).any(|j| !top.iter().any(|r| r.contains_key(&j))) {
            return None;
        }
        if top.len() > 1
            && top.iter().any(|r| r.len() != cols)
            && x[1..cols]
                .iter()
                .any(|v| !verticals.iter().any(|p| (p - v).abs() <= 0.4 * em))
        {
            return None;
        }
        (1, atomic(&x, &[0., edge]))
    };
    let mut y = vec![edge];
    y.extend(cuts);
    y.push(h);
    specs.extend(atomic(&x, &y).into_iter().map(|mut s| {
        s.row += n;
        s
    }));
    let mut grid = Grid::new("sparse_multiline", n + y.len() - 1, cols, specs);
    grid.issues.push("evidence=ruled_header_body_tracks".into());
    grid.require_atomic_tokens = true;
    grid.use_grid_index = true;
    let mut d = Value::Null;
    checked(&grid, t, &mut d).ok().filter(|c| integrity(c, &d))
}
/// 外框单列只有在多次出现独立粗体组标题和稳定正文时才允许细分。
pub(super) fn single(r: Region, t: &Text, c: &Candidate) -> Option<Candidate> {
    if t.rows.len() >= MAX_TRACKS || c.text_capture < 1. {
        return None;
    }
    let n = multi::target(t).filter(|&v| v >= 3)?;
    let b = c.cells.first()?.bbox;
    let mut x = multi::text_tracks(t, b[2], n)?;
    x[0] = b[0];
    let v = t
        .rows
        .iter()
        .map(|r| slots(r, &x))
        .collect::<Option<Vec<_>>>()?;
    let anchors = anchors(&v, n, t.median_glyph_height)?;
    let sections = v
        .iter()
        .enumerate()
        .filter_map(|(i, row)| {
            let label = row.get(&0)?;
            (row.len() == 1
                && label.source_char_indices.iter().all(|&id| {
                    r.page
                        .geometry
                        .chars
                        .get(id)
                        .is_some_and(inline::detection::bold)
                }))
            .then_some(i)
        })
        .collect::<HashSet<_>>();
    if sections.len() < 2 {
        return None;
    }
    let visual = t
        .glyphs
        .iter()
        .map(|g| (g.source_index, g.visual_row))
        .collect::<HashMap<_, _>>();
    let mut y = vec![b[1]];
    for cell in &c.cells {
        let i = y.len() - 1;
        let lines = cell
            .source_char_indices
            .iter()
            .map(|id| visual.get(id).copied())
            .collect::<Option<HashSet<_>>>()?;
        if lines.len() == 2
            && lines.contains(&i)
            && lines.contains(&(i + 1))
            && sections.contains(&i)
            && anchors.contains(&(i + 1))
        {
            let (a, b) = (t.rows[i].bbox[3], t.rows[i + 1].bbox[1]);
            if a >= b {
                return None;
            }
            y.push((a + b) / 2.)
        } else if lines.len() != 1 || !lines.contains(&i) {
            return None;
        }
        y.push(cell.bbox[3])
    }
    let mut specs = vec![];
    for i in 0..y.len() - 1 {
        if sections.contains(&i) {
            specs.push(spec(&x, &y, i, 0, i + 1, n))
        } else {
            specs.extend((0..n).map(|j| spec(&x, &y, i, j, i + 1, j + 1)))
        }
    }
    grid::full(specs, t, "framed_body_tracks", false)
}
