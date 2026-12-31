//! 对齐的财务数值列以右端点定列。左侧长标签按行缩进和基线衔接，不靠文本猜测数值。
use super::*;
/// 只重排数值候选的行号，原表、视觉行和字形索引仍可供其他候选复用。
pub(super) fn regroup(t: &Text) -> Text {
    let em = t.median_glyph_height;
    let cy = |i: &usize| geo::center(t.glyphs[*i].bbox)[1];
    let mut indices = (0..t.glyphs.len()).collect::<Vec<_>>();
    indices.sort_by(|a, b| {
        cy(a)
            .total_cmp(&cy(b))
            .then_with(|| t.glyphs[*a].bbox[0].total_cmp(&t.glyphs[*b].bbox[0]))
    });
    let mut groups: Vec<Vec<usize>> = vec![];
    for i in indices {
        if let Some(g) = groups
            .last_mut()
            .filter(|g| cy(&i) - middle(g, cy) <= (0.3 * em).max(0.75))
        {
            g.push(i)
        } else {
            groups.push(vec![i])
        }
    }
    let mut glyphs = t.glyphs.clone();
    let mut rows = vec![];
    for (i, mut ids) in groups.into_iter().enumerate() {
        ids.sort_by(|&a, &b| glyphs[a].bbox[0].total_cmp(&glyphs[b].bbox[0]));
        for &id in &ids {
            glyphs[id].visual_row = i
        }
        rows.push(Row {
            row_index: i,
            bbox: union(ids.iter().map(|&id| glyphs[id].bbox)),
            tokens: text::tokenize(&glyphs, &ids, 0.35 * t.median_glyph_width, em),
            glyph_ids: ids,
        });
    }
    Text {
        glyphs,
        rows,
        median_glyph_width: t.median_glyph_width,
        median_glyph_height: em,
    }
}
/// 会计数值允许括号、百分号与表示无值的横杠。
fn number(token: &Token) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\A(?:[+−-]?\(?\d+(?:[.,]\d+)*\)?[\s\x1c-\x1f]*[%‰]?|[-–—])\z").unwrap()
    });
    RE.is_match(token.text.trim_matches(ucd::is_space))
}
/// 按记录之间的空隙、数值右端和横跨标签列的阻断文字寻找独立区域。
pub(super) fn groups(t: &Text) -> Vec<(Vec<usize>, Vec<f64>)> {
    let em = t.median_glyph_height;
    let mut out = vec![];
    let mut active = Vec::<usize>::new();
    let mut anchors = Vec::<f64>::new();
    for row in &t.rows {
        let values = row.tokens.iter().filter(|v| number(v)).collect::<Vec<_>>();
        if values.len() < 2 {
            continue;
        }
        let positions = values.iter().map(|v| v.bbox[2]).collect::<Vec<_>>();
        let prefix = |r: &Row| {
            r.tokens
                .iter()
                .any(|v| !number(v) && v.bbox[2] < values[0].bbox[0])
        };
        let i = row.row_index;
        if active.is_empty()
            && !prefix(row)
            && !(i > 0 && row.bbox[1] - t.rows[i - 1].bbox[3] < em && prefix(&t.rows[i - 1]))
        {
            continue;
        }
        if positions.windows(2).any(|p| p[1] - p[0] < 2. * em) {
            continue;
        }
        if let Some(&last) = active.last() {
            let matches = positions
                .iter()
                .all(|x| anchors.iter().any(|a| (x - a).abs() <= 0.65 * em));
            let limit = values
                .iter()
                .map(|v| v.bbox[0])
                .fold(f64::INFINITY, f64::min)
                - 0.5 * em;
            let barrier = t.rows[last + 1..i]
                .iter()
                .flat_map(|r| &r.tokens)
                .any(|v| v.bbox[0] < limit && v.bbox[2] > limit + em);
            if !matches || barrier || row.bbox[1] - t.rows[last].bbox[3] > 22. * em {
                out.push((std::mem::take(&mut active), std::mem::take(&mut anchors)))
            }
        }
        if active.is_empty() || positions.len() > anchors.len() {
            anchors = positions
        }
        active.push(i);
    }
    if !active.is_empty() {
        out.push((active, anchors))
    }
    out
}
/// 重复数值区域需要多列表头与横线证明，保留靠近末行的标签续行和真实外框。
pub(super) fn bounds(t: &Text, ids: &[usize], anchors: &[f64], lines: &[Rule]) -> Option<Box4> {
    let em = t.median_glyph_height;
    let (first, mut last) = (*ids.first()?, *ids.last()?);
    let min = ids
        .iter()
        .flat_map(|&i| &t.rows[i].tokens)
        .filter(|v| number(v))
        .map(|v| v.bbox[0])
        .reduce(f64::min)?;
    let labels = t.rows[first..=last]
        .iter()
        .flat_map(|r| &r.tokens)
        .filter(|v| v.bbox[2] < min && !number(v))
        .map(|v| v.bbox)
        .collect::<Vec<_>>();
    if labels.is_empty() || anchors.len() < 2 {
        return None;
    }
    let b = union(labels.into_iter());
    let mut l = b[0];
    let mut right = maximum(anchors);
    let mid = (b[2] + min) / 2.;
    let mut top = first;
    while top > 0 {
        let prev = &t.rows[top - 1];
        if t.rows[top].bbox[1] - prev.bbox[3] > 5. * em
            || prev.tokens.iter().any(|v| {
                v.bbox[0] < l - 3. * em
                    || v.bbox[2] > right + em
                    || v.bbox[0] < mid - em && v.bbox[2] > mid + em
            })
            || prev.tokens.len() == 1 && prev.bbox[0] >= min && width(prev.bbox) > 8. * em
        {
            break;
        }
        top -= 1
    }
    let header = &t.rows[top..first];
    l = header
        .iter()
        .flat_map(|r| &r.tokens)
        .filter(|v| v.bbox[2] < min)
        .map(|v| v.bbox[0])
        .fold(l, f64::min);
    if let Some(row) = header.iter().find(|r| r.tokens.len() >= 2)
        && let Some(c) = lines
            .iter()
            .filter(|p| {
                !p.vertical
                    && p.start <= min
                    && p.end >= right - em
                    && (0.0..=em).contains(&(row.bbox[1] - p.pos))
            })
            .map(|p| p.pos)
            .reduce(f64::max)
    {
        top = header.iter().find(|r| r.bbox[3] > c)?.row_index
    }
    if !t.rows[top..first]
        .iter()
        .any(|row| row.tokens.len() >= 2 && row.tokens.iter().any(|v| !number(v)))
    {
        return None;
    }
    if lines
        .iter()
        .filter(|p| {
            !p.vertical
                && p.length() >= (3. * em).max(0.3 * (right - min))
                && p.start <= right
                && p.end >= min
                && t.rows[top].bbox[1] - em <= p.pos
                && p.pos <= t.rows[last].bbox[3] + em
        })
        .count()
        < 2
    {
        return None;
    }
    while let Some(next) = t.rows.get(last + 1) {
        if next.bbox[1] - t.rows[last].bbox[3] > 0.8 * em
            || next.tokens.iter().any(|v| v.bbox[2] >= min)
        {
            break;
        }
        last += 1
    }
    right = t.rows[top..=last]
        .iter()
        .flat_map(|r| &r.tokens)
        .map(|v| v.bbox[2])
        .fold(right, f64::max);
    let (a, b) = (t.rows[top].bbox[1], t.rows[last].bbox[3]);
    let borders = lines
        .iter()
        .filter(|p| {
            !p.vertical
                && p.start <= l + em
                && p.end >= right - em
                && a - em <= p.pos
                && p.pos <= b + em
                && p.length() <= 1.15 * (right - l) + 2. * em
        })
        .collect::<Vec<_>>();
    l = borders.iter().map(|p| p.start).fold(l, f64::min);
    right = borders.iter().map(|p| p.end).fold(right, f64::max);
    let near = lines
        .iter()
        .filter(|p| !p.vertical && p.start <= min && p.end >= right - em)
        .map(|p| p.pos);
    let upper = near
        .clone()
        .filter(|p| (0.0..=em).contains(&(a - p)))
        .reduce(f64::min)
        .unwrap_or(a - 0.2 * em);
    let lower = near
        .filter(|p| (0.0..=em).contains(&(p - b)))
        .reduce(f64::max)
        .unwrap_or(b + 0.2 * em);
    Some([l - 0.2 * em, upper, right + 0.2 * em, lower])
}
/// 两列之间需要共同的净空，标题文字可以收紧已有的分界。
fn gutter(a: &[Box4], b: &[Box4], em: f64) -> Option<f64> {
    let lo = a.iter().map(|v| v[2]).reduce(f64::max)?;
    let hi = b.iter().map(|v| v[0]).reduce(f64::min)?;
    (hi - lo >= 0.3 * em).then_some((hi + lo) / 2.)
}
/// 以选定坐标的最近距离确定所有者，等距时保留左侧列。
fn nearest(values: &[f64], p: f64) -> usize {
    (0..values.len())
        .min_by(|&a, &b| (p - values[a]).abs().total_cmp(&(p - values[b]).abs()))
        .unwrap()
}
/// 从共同数值空白区确定列界；额外文字列须同时出现在表头和正文。
fn tracks(t: &Text, data: &[&Row], header: &[Row], w: f64) -> Option<Vec<f64>> {
    let em = t.median_glyph_height;
    let values = data
        .iter()
        .map(|r| r.tokens.iter().filter(|v| number(v)).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let anchors = values.iter().rev().max_by_key(|v| v.len())?;
    if anchors.len() < 2 {
        return None;
    }
    let ends = anchors.iter().map(|v| v.bbox[2]).collect::<Vec<_>>();
    let mut buckets = vec![vec![]; anchors.len()];
    for token in values.iter().flatten() {
        let i = nearest(&ends, token.bbox[2]);
        if (token.bbox[2] - ends[i]).abs() > 0.65 * em {
            return None;
        }
        buckets[i].push(token.bbox)
    }
    if buckets.iter().any(|b| b.len() < 2) {
        return None;
    }
    let first = buckets[0].iter().map(|v| v[0]).reduce(f64::min)?;
    let prefix = |rows: &[Row]| {
        rows.iter()
            .flat_map(|r| &r.tokens)
            .filter(|v| v.bbox[2] < first && !number(v))
            .map(|v| v.bbox[2])
            .reduce(f64::max)
    };
    let i = data[0].row_index;
    let left = prefix(&t.rows[i..]).or_else(|| prefix(&t.rows[i.saturating_sub(2)..i]))?;
    let mut x = vec![0., (left + first) / 2.];
    for p in buckets.windows(2) {
        x.push(gutter(&p[0], &p[1], em)?)
    }
    let centers = anchors
        .iter()
        .map(|v| geo::center(v.bbox)[0])
        .collect::<Vec<_>>();
    let last = ends[ends.len() - 1];
    let right = buckets.last()?.iter().map(|v| v[2]).reduce(f64::max)?;
    for row in header {
        let mut slots = vec![vec![]; anchors.len()];
        for v in &row.tokens {
            let center = geo::center(v.bbox)[0];
            if center >= x[1] && center <= last + em {
                slots[nearest(&centers, center)].push(v.bbox)
            }
        }
        if slots.iter().all(|s| s.len() == 1) {
            for (b, v) in buckets.iter_mut().zip(slots) {
                b.push(v[0])
            }
        }
    }
    for (i, p) in buckets.windows(2).enumerate() {
        if let Some(mid) = gutter(&p[0], &p[1], em) {
            x[i + 2] = mid
        }
    }
    let mut extra = header
        .iter()
        .flat_map(|r| &r.tokens)
        .filter(|v| v.bbox[0] > right + 0.5 * em)
        .collect::<Vec<_>>();
    extra.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
    let mut other = Vec::<f64>::new();
    for token in extra {
        let center = geo::center(token.bbox)[0];
        if other.last().is_none_or(|v| center - v > 2. * em) {
            other.push(center)
        }
    }
    if !other.is_empty() {
        let mut cols = vec![vec![]; other.len()];
        let mut first = f64::INFINITY;
        for token in t.rows[header.len()..]
            .iter()
            .flat_map(|r| &r.tokens)
            .filter(|v| v.bbox[0] > right + 0.5 * em)
        {
            first = first.min(token.bbox[0]);
            cols[nearest(&other, geo::center(token.bbox)[0])].push(token.bbox)
        }
        if !first.is_finite() {
            return None;
        }
        x.push((right + first) / 2.);
        for p in cols.windows(2) {
            x.push(gutter(&p[0], &p[1], em)?)
        }
    }
    x.push(w);
    Some(x)
}
/// 用编号、单位标题和缩进决定左侧续行是独立记录还是相邻金额的描述。
fn body(t: &Text, start: usize, x: f64) -> Vec<Vec<&Row>> {
    static SECTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:[一二三四五六七八九十]+|\d+)[、.]").unwrap());
    static UNIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[（(].+[）)]$").unwrap());
    let em = t.median_glyph_height;
    let mut groups: Vec<Vec<&Row>> = vec![];
    let mut pending: Vec<&Row> = vec![];
    for row in &t.rows[start..] {
        let numeric = row.tokens.iter().any(|v| number(v) && v.bbox[0] >= x);
        let label = row
            .tokens
            .iter()
            .filter(|v| v.bbox[2] <= x)
            .map(|v| v.bbox[0])
            .reduce(f64::min);
        let only = label.is_some() && !numeric;
        if let Some(prev) = pending.last() {
            let section = pending
                .iter()
                .flat_map(|r| &r.tokens)
                .any(|v| SECTION.is_match(&v.text));
            let unit = !only
                && pending.len() == 1
                && label.is_some_and(|l| {
                    prev.tokens.iter().any(|v| {
                        v.bbox[2] <= x && l > v.bbox[0] + 0.5 * em && UNIT.is_match(&v.text)
                    })
                });
            let gap = row.bbox[1] - prev.bbox[3];
            if gap > em || section && label.is_some() && gap > 0.5 * em || unit && gap > 0.25 * em {
                groups.push(std::mem::take(&mut pending))
            }
            pending.push(row);
            if !only {
                groups.push(std::mem::take(&mut pending))
            }
        } else if numeric {
            groups.push(vec![row])
        } else if only {
            if let Some(last) = groups.last_mut() {
                let b = last
                    .iter()
                    .flat_map(|r| &r.tokens)
                    .filter(|v| number(v))
                    .map(|v| v.bbox[3])
                    .reduce(f64::max)
                    .unwrap_or(-1.);
                let l = last
                    .iter()
                    .flat_map(|r| &r.tokens)
                    .filter(|v| v.bbox[2] <= x)
                    .map(|v| v.bbox[0])
                    .reduce(f64::min);
                if row.bbox[1] < b - 0.1 * em && l.is_some_and(|l| row.bbox[0] > l + 0.5 * em) {
                    last.push(row);
                    continue;
                }
            }
            pending.push(row)
        } else if let Some(last) = groups.last_mut() {
            last.push(row)
        }
    }
    if !pending.is_empty() {
        groups.push(pending)
    }
    groups
}
/// 根据连续叶子列、表头下方的短横线和额外说明列恢复所有跨度。
fn specs(
    (x, y): (&[f64], &[f64]),
    logical: &[Vec<&Row>],
    header: usize,
    extra: usize,
    label: bool,
    lines: &[Rule],
    em: f64,
) -> Option<Vec<Spec>> {
    let cols = x.len() - 1;
    let w = x[cols];
    let n = logical.len();
    let mut spans = HashMap::new();
    if label {
        spans.insert((0, 0), (header, 1));
    }
    for (i, rows) in logical[..header].iter().enumerate() {
        for v in rows.iter().flat_map(|r| &r.tokens) {
            let b = v.bbox;
            let crossed = (0..cols)
                .filter(|&j| b[0] < x[j + 1] && b[2] > x[j])
                .collect::<Vec<_>>();
            if crossed.len() == 2 && (geo::center(b)[0] - x[crossed[1]]).abs() <= 0.65 * em {
                spans.insert((i, crossed[0]), (1, 2));
            }
            let limit = logical[i + 1].first()?.bbox[1] + 0.25 * em;
            if let Some(l) = lines
                .iter()
                .filter(|l| {
                    !l.vertical
                        && b[3] - 0.2 * em <= l.pos
                        && l.pos <= limit
                        && l.start <= b[0]
                        && l.end >= b[2]
                        && l.length() < 0.85 * w
                        && ((l.start + l.end - b[0] - b[2]) / 2.).abs() <= 0.75 * em
                })
                .min_by(|a, b| a.length().total_cmp(&b.length()))
            {
                let covered = (1..cols)
                    .filter(|&j| (l.start - em..=l.end + em).contains(&((x[j] + x[j + 1]) / 2.)))
                    .collect::<Vec<_>>();
                if covered.len() > 1
                    && covered.len() < cols
                    && covered.len() == covered[covered.len() - 1] - covered[0] + 1
                {
                    spans.insert((i, covered[0]), (1, covered.len()));
                }
            }
        }
    }
    for j in extra..cols {
        if logical[header..]
            .iter()
            .flatten()
            .flat_map(|r| &r.tokens)
            .any(|v| (x[j]..=x[j + 1]).contains(&geo::center(v.bbox)[0]))
        {
            spans.insert((header, j), (n - header, 1));
        }
    }
    let mut occupied = HashSet::new();
    let mut out = vec![];
    for i in 0..n {
        for j in 0..cols {
            if occupied.contains(&(i, j)) {
                continue;
            }
            let (rs, cs) = spans.get(&(i, j)).copied().unwrap_or((1, 1));
            if rs == 0 || i + rs > n || j + cs > cols {
                return None;
            }
            for r in i..i + rs {
                occupied.extend((j..j + cs).map(|c| (r, c)))
            }
            out.push(spec(x, y, i, j, i + rs, j + cs))
        }
    }
    Some(out)
}
/// 既有完整线框不被数值列改写；同一表头词元不能落到多个单元。
pub(super) fn build(r: Region, t: &Text) -> Option<Candidate> {
    static CLOCK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d{1,2}[：:]\d{2}").unwrap());
    let [w, h] = r.size();
    let rules = r.rules();
    let horizontal = rules.iter().filter(|l| !l.vertical).collect::<Vec<_>>();
    if horizontal.len() < 2 {
        return None;
    }
    let full = horizontal.iter().filter(|l| l.length() >= 0.8 * w).count();
    if full >= 4
        || full >= 3
            && rules
                .iter()
                .filter(|l| l.vertical && l.length() >= 0.6 * h)
                .count()
                >= 3
    {
        return None;
    }
    let regions = groups(t);
    let [(ids, anchor)] = regions.as_slice() else {
        return None;
    };
    if ids.len() < 2 || anchor.len() > 4 {
        return None;
    }
    let first = ids[0];
    let em = t.median_glyph_height;
    if !(1..=8).contains(&first)
        || t.glyphs.iter().any(|g| {
            g.visual_row < first
                && !g.text.is_empty()
                && g.text.chars().all(ucd::is_digit)
                && height(g.bbox) < 0.65 * em
        })
    {
        return None;
    }
    let rows = ids.iter().map(|&i| &t.rows[i]).collect::<Vec<_>>();
    let top = &t.rows[..first];
    let x = tracks(t, &rows, top, w)?;
    let cols = x.len() - 1;
    if !(4..=5).contains(&cols) || anchor.len() + 1 > cols {
        return None;
    }
    let left = |r: &Row| r.tokens.iter().filter(|v| v.bbox[2] <= x[1]).count() >= 2;
    if top.iter().any(left) && rows.iter().filter(|r| left(r)).count() >= 3 {
        return None;
    }
    let labels = t
        .glyphs
        .iter()
        .filter(|g| g.bbox[0] < x[1])
        .map(|g| g.text.as_str())
        .collect::<String>();
    if CLOCK.is_match(&labels) || !top.iter().any(|r| r.tokens.len() >= 2) {
        return None;
    }
    let end = top
        .iter()
        .filter(|r| r.tokens.iter().any(|v| v.bbox[0] >= x[1]))
        .map(|r| r.row_index + 1)
        .max()
        .unwrap_or(first);
    let body = body(t, end, x[1]);
    if body.len() < 2 {
        return None;
    }
    let header = t.rows[..end]
        .iter()
        .filter(|r| r.tokens.iter().any(|v| v.bbox[2] > x[1]))
        .collect::<Vec<_>>();
    let label = header.len() != end;
    let mut logical = if header
        .windows(2)
        .any(|p| p[0].bbox[3] > p[1].bbox[1] + 0.4 * em)
    {
        vec![header.clone()]
    } else {
        header.iter().map(|&r| vec![r]).collect::<Vec<_>>()
    };
    let n = logical.len();
    logical.extend(body);
    let mut extents = vec![];
    for (i, rows) in logical.iter().enumerate() {
        let mut selected = rows
            .iter()
            .flat_map(|r| &r.tokens)
            .filter(|v| i < n || v.bbox[2] <= x[anchor.len() + 1])
            .map(|v| v.bbox);
        extents.push(selected.by_ref().reduce(geo::union_pair)?)
    }
    let mut y = vec![0.];
    for p in extents.windows(2) {
        if p[0][3] > p[1][1] + 0.4 * em {
            return None;
        }
        y.push((p[0][3] + p[1][1]) / 2.)
    }
    y.push(h);
    let specs = specs((&x, &y), &logical, n, anchor.len() + 1, label, &rules, em)?;
    let mut grid = Grid::new("sparse_multiline", logical.len(), cols, specs);
    grid.use_grid_index = true;
    grid.issues.push("evidence=aligned_numeric_grid".into());
    let c = grid.build(t)?;
    for v in header.iter().flat_map(|r| &r.tokens) {
        let ids = v
            .source_char_indices
            .iter()
            .copied()
            .collect::<HashSet<_>>();
        if c.cells
            .iter()
            .filter(|v| v.source_char_indices.iter().any(|id| ids.contains(id)))
            .take(2)
            .count()
            > 1
        {
            return None;
        }
    }
    Some(c)
}
/// 在整页范围寻找对齐金额区域，原框需再次通过同一套区域恢复。
pub(crate) fn regions(page: &PdfTablePage, excluded: &[Box4]) -> Vec<Box4> {
    let [w, h] = page.page_size;
    let region = Region::new(page, [0., 0., w, h], 0);
    let read = |r: Region| {
        text::build(r, selected(&r.page.geometry.chars, r.bbox, Some(0)))
            .as_ref()
            .map(regroup)
    };
    let Some(t) = read(region) else { return vec![] };
    let lines = region.rules();
    groups(&t)
        .into_iter()
        .filter_map(|(ids, anchors)| {
            if ids.len() < 3 || anchors.len() < 3 {
                return None;
            }
            let b = bounds(&t, &ids, &anchors, &lines)?;
            if excluded.iter().any(|&v| geo::overlap(b, v, true) >= 0.5) {
                return None;
            }
            let r = Region::new(page, b, 0);
            build(r, &read(r)?)?;
            Some(b)
        })
        .collect()
}
