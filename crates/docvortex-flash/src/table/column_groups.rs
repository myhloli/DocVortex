//! 从叶子标题向上恢复多层分组，在正文与已有网格一致时才允许改写。
use super::*;
#[derive(Clone, Copy)]
struct Heading {
    start: usize,
    stop: usize,
    level: usize,
    center: f64,
    parent: Option<usize>,
}
struct Header {
    levels: usize,
    specs: Vec<Spec>,
    ruled: HashSet<(usize, usize)>,
}
/// 父标题应覆盖至少两个连续子项；有横线时以唯一横线为准，否则依赖严格的居中关系。
fn children(
    parents: &[&Token],
    nodes: &[Heading],
    active: &[usize],
    x: &[f64],
    rails: &[&Rule],
    em: f64,
) -> Option<Vec<Vec<usize>>> {
    let centers = parents
        .iter()
        .map(|t| geo::center(t.bbox)[0])
        .collect::<Vec<_>>();
    let mut matched = vec![];
    if !rails.is_empty() {
        for &p in &centers {
            let mut hits = rails.iter().filter(|l| l.start < p && p < l.end);
            matched.push(*hits.next()?);
            if hits.next().is_some() {
                return None;
            }
        }
        if rails.iter().any(|l| !matched.contains(l)) {
            return None;
        }
    }
    let mut groups = vec![vec![]; parents.len()];
    for &i in active {
        let p = nodes[i].center;
        let owner = if rails.is_empty() {
            (0..parents.len())
                .min_by(|&i, &j| (centers[i] - p).abs().total_cmp(&(centers[j] - p).abs()))?
        } else {
            let mut ids = matched
                .iter()
                .enumerate()
                .filter(|(_, l)| l.start - 0.25 <= p && p <= l.end + 0.25);
            let Some((id, _)) = ids.next() else { continue };
            if ids.next().is_some() {
                return None;
            }
            id
        };
        groups[owner].push(i)
    }
    for ((v, c), g) in parents.iter().zip(centers).zip(&groups) {
        if g.len() < 2 || g.windows(2).any(|p| nodes[p[0]].stop != nodes[p[1]].start) {
            return None;
        }
        let (a, b) = (nodes[g[0]], nodes[*g.last()?]);
        let pitch = g
            .windows(2)
            .map(|p| nodes[p[1]].center - nodes[p[0]].center)
            .reduce(f64::min)?;
        if (c - (a.center + b.center) / 2.).abs() > (1.25 * em).min(0.22 * pitch) {
            return None;
        }
        if rails.is_empty()
            && g.iter().any(|&id| {
                let node = nodes[id];
                (c - node.center).abs() < 0.45 * em
                    && x[node.start] <= v.bbox[0]
                    && v.bbox[2] <= x[node.stop]
            })
        {
            return None;
        }
        if v.bbox[0] < x[a.start] - 0.25 || v.bbox[2] > x[b.stop] + 0.25 {
            return None;
        }
    }
    Some(groups)
}
/// 逐层建立叶子列、跨行桩列和有独立横线支持的标题范围。
fn header(rows: &[&Row], x: &[f64], rules: &[Rule], bottom: f64, em: f64) -> Option<Header> {
    let last = rows.last()?;
    let leaves = body::slots(last, x)?;
    if leaves.len() < 2 {
        return None;
    }
    let n = x.len() - 1;
    let mut nodes = leaves
        .iter()
        .map(|(&i, t)| Heading {
            start: i,
            stop: i + 1,
            level: 0,
            center: geo::center(t.bbox)[0],
            parent: None,
        })
        .collect::<Vec<_>>();
    let mut active = (0..nodes.len()).collect::<Vec<_>>();
    let stubs = (0..n)
        .filter(|c| !leaves.contains_key(c))
        .collect::<std::collections::BTreeSet<_>>();
    let mut used = HashSet::new();
    let mut y = vec![bottom];
    let mut ruled = HashSet::new();
    let mut top = last.bbox[1];
    for row in rows[..rows.len() - 1].iter().rev() {
        let mut parents = vec![];
        for t in &row.tokens {
            let c = x
                .partition_point(|&p| p <= geo::center(t.bbox)[0])
                .wrapping_sub(1);
            if stubs.contains(&c) && x[c] - 0.25 <= t.bbox[0] && t.bbox[2] <= x[c + 1] + 0.25 {
                if !used.insert(c) {
                    return None;
                }
            } else {
                parents.push(t)
            }
        }
        if parents.is_empty() {
            continue;
        }
        if y.len() == 1
            && parents.len() >= 2
            && body::slots(row, x).is_some_and(|s| {
                !s.is_empty()
                    && s.iter().all(|(i, t)| {
                        stubs.contains(i)
                            || leaves.get(i).is_some_and(|a| {
                                (t.bbox[0] + t.bbox[2] - a.bbox[0] - a.bbox[2]).abs() <= 0.9 * em
                            })
                    })
            })
        {
            top = row.bbox[1];
            continue;
        }
        let lower = parents.iter().map(|p| p.bbox[3]).reduce(f64::max)?;
        if lower >= top {
            return None;
        }
        let rails = rules
            .iter()
            .filter(|r| !r.vertical && lower <= r.pos && r.pos <= top && r.length() > em)
            .collect::<Vec<_>>();
        let positions = rails.iter().map(|l| l.pos).collect::<Vec<_>>();
        if maximum(&positions) - minimum(&positions) > 0.15 * em {
            return None;
        }
        let groups = children(&parents, &nodes, &active, x, &rails, em)?;
        let level = y.len();
        y.push(if positions.is_empty() {
            (lower + top) / 2.
        } else {
            median(positions)
        });
        active.clear();
        for (token, g) in parents.iter().zip(groups) {
            for &i in &g {
                nodes[i].parent = Some(level)
            }
            let (start, stop) = (nodes[*g.first()?].start, nodes[*g.last()?].stop);
            if !rails.is_empty() {
                ruled.insert((start, stop));
            }
            active.push(nodes.len());
            nodes.push(Heading {
                start,
                stop,
                level,
                center: geo::center(token.bbox)[0],
                parent: None,
            })
        }
        top = parents.iter().map(|p| p.bbox[1]).reduce(f64::min)?;
    }
    let levels = y.len();
    if levels < 2 {
        return None;
    }
    y.push(0.);
    y.reverse();
    let mut specs = nodes
        .iter()
        .map(|v| {
            spec(
                x,
                &y,
                levels - v.parent.unwrap_or(levels),
                v.start,
                levels - v.level,
                v.stop,
            )
        })
        .collect::<Vec<_>>();
    specs.extend(stubs.into_iter().map(|j| spec(x, &y, 0, j, levels, j + 1)));
    Some(Header {
        levels,
        specs,
        ruled,
    })
}
/// 正文仅允许完整列行和独立章节行，所有叶子列之间必须具有共同留白。
fn tracks(rows: &[Row], w: f64, em: f64) -> Option<Vec<f64>> {
    let (cols, n) = mode(rows.iter().map(|r| r.tokens.len()))?;
    if !(3..=20).contains(&cols)
        || n < 3
        || (n as f64) < 0.65 * rows.len() as f64
        || rows
            .iter()
            .any(|r| r.tokens.len() != cols && r.tokens.len() != 1)
    {
        return None;
    }
    let full = rows.iter().filter(|r| r.tokens.len() == cols);
    let mut x = vec![0.];
    for j in 1..cols {
        let l = full
            .clone()
            .map(|r| r.tokens[j - 1].bbox[2])
            .reduce(f64::max)?;
        let u = full.clone().map(|r| r.tokens[j].bbox[0]).reduce(f64::min)?;
        if u - l < 0.35 * em {
            return None;
        }
        x.push((l + u) / 2.)
    }
    x.push(w);
    Some(x)
}
/// 没有横线的章节行必须有持续缩进和不同宽度的子项，以排除正文续行。
fn distinct(rows: &[Row], i: usize, y: &[f64], rails: &[f64], cols: usize, em: f64) -> bool {
    let (a, b) = (rows[i + 1].tokens[0].bbox, rows[i + 2].tokens[0].bbox);
    let (mut low, mut high) = (a[2].min(b[2]), a[2].max(b[2]));
    if high - low >= 0.6 * em {
        return true;
    }
    if rails.contains(&y[i + 1]) || rails.contains(&y[i + 2]) {
        return false;
    }
    let (mut left, mut right) = (a[0].min(b[0]), a[0].max(b[0]));
    for j in i + 3..rows.len() {
        if rails.contains(&y[j]) || rows[j].tokens.len() != cols {
            break;
        }
        let v = rows[j].tokens[0].bbox;
        left = left.min(v[0]);
        right = right.max(v[0]);
        if left < rows[i].bbox[0] + 0.5 * em || right - left > 0.25 * em {
            break;
        }
        low = low.min(v[2]);
        high = high.max(v[2]);
        if high - low >= 0.6 * em {
            return true;
        }
    }
    false
}
/// 所有物理横线都应被行边界消耗，只有带独立上框的组标题可覆盖整行。
fn data(rows: &[Row], rails: &[f64], x: &[f64], h: f64, em: f64, n: usize) -> Option<Vec<Spec>> {
    let cols = x.len() - 1;
    if rails.len() == 1
        && body::prose(
            &rows
                .iter()
                .map(|r| r.tokens.iter().enumerate().collect())
                .collect::<Vec<_>>(),
            cols,
            em,
        )
    {
        return None;
    }
    let mut y = vec![rails[0]];
    for p in rows.windows(2) {
        let (a, b) = (p[0].bbox[3], p[1].bbox[1]);
        if a > b + 0.25 {
            return None;
        }
        let mut div = rails[1..]
            .iter()
            .copied()
            .filter(|&v| a - 0.25 <= v && v <= b + 0.25);
        y.push(div.next().unwrap_or((a + b) / 2.));
        if div.next().is_some() {
            return None;
        }
    }
    y.push(h);
    if rails.iter().any(|v| !y.contains(v)) {
        return None;
    }
    let mut out = vec![];
    for (i, r) in rows.iter().enumerate() {
        if r.tokens.len() == 1 {
            if i + 2 >= rows.len()
                || rows[i + 1..=i + 2].iter().any(|v| v.tokens.len() != cols)
                || r.bbox[0] >= x[1]
                || y[i + 1] - y[i] > 3. * em
            {
                return None;
            }
            if rails.contains(&y[i]) {
                out.push(Spec::new(i + n, 0, 1, cols, [0., y[i], x[cols], y[i + 1]]));
                continue;
            }
            let (a, b) = (rows[i + 1].tokens[0].bbox[0], rows[i + 2].tokens[0].bbox[0]);
            if r.bbox[2] >= x[1]
                || a.min(b) < r.bbox[0] + 0.5 * em
                || (a - b).abs() > 0.25 * em
                || !distinct(rows, i, &y, rails, cols, em)
            {
                return None;
            }
        }
        for j in 0..cols {
            out.push(Spec::new(i + n, j, 1, 1, [x[j], y[i], x[j + 1], y[i + 1]]))
        }
    }
    Some(out)
}
/// 已有正文的字符、行号和跨度不变，表头扩列必须有横线支持。
fn preserves(
    new: &Candidate,
    prev: &Candidate,
    levels: usize,
    ruled: &HashSet<(usize, usize)>,
) -> bool {
    let offset = new.rows - prev.rows;
    let by_id = new
        .cells
        .iter()
        .filter(|v| !v.source_char_indices.is_empty())
        .map(|v| (&v.source_char_indices, v))
        .collect::<HashMap<_, _>>();
    let mut expanded = false;
    for old in &prev.cells {
        if old.source_char_indices.is_empty() || offset > 0 && old.row + offset < levels {
            continue;
        }
        let Some(cell) = by_id.get(&old.source_char_indices) else {
            return false;
        };
        if cell.content != old.content
            || cell.row != old.row + offset
            || cell.rowspan != old.rowspan
        {
            return false;
        }
        if cell.col == old.col && cell.colspan == old.colspan
            || offset > 0
                && cell.row >= levels
                && cell.colspan == new.cols
                && old.col == 0
                && cell.col == 0
        {
            continue;
        }
        if cell.row >= levels
            || !ruled.contains(&(cell.col, cell.col + cell.colspan))
            || cell.col > old.col
            || old.col + old.colspan > cell.col + cell.colspan
        {
            return false;
        }
        expanded = true
    }
    offset > 0 || expanded
}
/// 只有分组层级完整、正文稳定且不破坏已有结果时才替换原候选。
pub(super) fn build(r: Region, t: &Text, prev: Option<&Candidate>) -> Option<Candidate> {
    if t.rows.len() < 5 || r.page.drawing_lines.len() < 3 {
        return None;
    }
    let [w, h] = r.size();
    let rules = r.rules();
    let em = t.median_glyph_height;
    if rules
        .iter()
        .any(|l| l.vertical && em < l.pos && l.pos < w - em)
    {
        return None;
    }
    let full = unique(
        rules
            .iter()
            .filter(|l| !l.vertical && l.length() >= 0.95 * w)
            .map(|l| l.pos),
    );
    if full.len() < 3 || full[0] > 0.4 * em || h - full.last()? > 0.4 * em {
        return None;
    }
    let mut rails = &full[1..full.len() - 1];
    if rails[0] - full[0] <= 0.45 * em && t.rows.iter().all(|r| rails[0] < r.bbox[1]) {
        rails = &rails[1..]
    }
    if let Some(&v) = rails.last()
        && full.last()? - v <= 0.45 * em
        && t.rows.iter().all(|r| v > r.bbox[3])
    {
        rails = &rails[..rails.len() - 1]
    }
    let edge = *rails.first()?;
    let top = t
        .rows
        .iter()
        .take(5)
        .filter(|r| r.bbox[3] <= edge + 0.25)
        .collect::<Vec<_>>();
    if !(2..=4).contains(&top.len()) || t.rows[top.len()].bbox[1] < edge - 0.25 {
        return None;
    }
    let body = &t.rows[top.len()..];
    let x = tracks(body, w, em)?;
    let Header {
        levels,
        mut specs,
        ruled,
    } = header(&top, &x, &rules, edge, em)?;
    let rows = levels + body.len();
    let cols = x.len() - 1;
    if prev.is_some_and(|p| p.cols != cols || p.rows > rows || p.rows == rows && ruled.is_empty()) {
        return None;
    }
    specs.extend(data(body, rails, &x, h, em, levels)?);
    let mut g = Grid::new("sparse_multiline", rows, cols, specs);
    g.issues.push("evidence=column_group_hierarchy".into());
    g.require_atomic_tokens = true;
    g.align_rowspans = true;
    g.use_grid_index = true;
    let mut diag = grid::Diagnostic::default();
    let c = g.evaluate(t, &mut diag)?;
    (c.text_capture == 1.
        && c.order_consistency == 1.
        && diag.ambiguity == Some(0.)
        && prev.is_none_or(|p| preserves(&c, p, levels, &ruled)))
    .then_some(c)
}
