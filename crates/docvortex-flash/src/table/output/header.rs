//! 借助贯穿表体的首横线和已识别的度量列，恢复紧贴表体上边界的单层与分组表头。
use super::*;
pub(super) struct Header {
    pub bbox: Box4,
    pub lines: BTreeSet<i64>,
    pub html: String,
    pub members: Vec<usize>,
}
/// 十六进制清单也可作为硬件参数表的列锚点。
pub(crate) fn measured(value: &str) -> bool {
    static HEX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^0[xX][0-9a-fA-F]+(?:(?:\s*,\s*|\s+)0[xX][0-9a-fA-F]+)*$").unwrap()
    });
    numeric_value(value) && value.chars().any(ucd::is_decimal) || HEX.is_match(value.trim())
}
/// 只参考表体前三行中至少含两处单格数值、且首行即有数值的列。
fn measures(body: &Native) -> BTreeMap<usize, Vec<&Cell>> {
    let mut map: BTreeMap<usize, Vec<&Cell>> = BTreeMap::new();
    for c in &body.cells {
        if c.row < 3 && c.colspan == 1 && c.rowspan == 1 && measured(&c.content) {
            map.entry(c.col).or_default().push(c)
        }
    }
    map.retain(|_, v| v.len() >= 2 && v.iter().any(|c| c.row == 0));
    map
}
/// 表体每个单元格上报的列轨必须一致，且所有边界完备并严格递增。
fn tracks(body: &Native, em: f64) -> Option<Vec<f64>> {
    let mut xs = vec![None; body.cols + 1];
    for c in &body.cells {
        for (i, x) in [(c.col, c.bbox[0]), (c.col + c.colspan, c.bbox[2])] {
            if (*xs.get_mut(i)?.get_or_insert(x) - x).abs() > 0.05 * em {
                return None;
            }
        }
    }
    let v = xs.into_iter().collect::<Option<Vec<_>>>()?;
    increasing(&v).then_some(v)
}
/// 末层标题的每个字形完整落在一个列轨内，相邻标题之间必须存在足够间隙。
fn peers<'a>(
    row: &Row,
    glyphs: &HashMap<usize, &'a Glyph>,
    xs: &[f64],
    em: f64,
) -> Option<BTreeMap<usize, Vec<&'a Glyph>>> {
    let mut out: BTreeMap<usize, Vec<&Glyph>> = BTreeMap::new();
    let mut gs = row
        .glyph_ids
        .iter()
        .map(|id| glyphs[id])
        .collect::<Vec<_>>();
    gs.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
    let mut prev = None;
    for g in gs {
        let [l, _, r, _] = g.bbox;
        let j = xs.partition_point(|&x| x <= (l + r) / 2.).checked_sub(1)?;
        if g.writing_angle != Some(0)
            || l < xs[j] - 0.16 * em
            || r > *xs.get(j + 1)? + 0.16 * em
            || prev.is_some_and(|(k, end)| j != k && l - end < 0.3 * em)
        {
            return None;
        }
        out.entry(j).or_default().push(g);
        prev = Some((j, r))
    }
    Some(out)
}
/// 两层表头之间的局部横线，仅可覆盖相邻的部分列，不能横贯整张表。
fn partial(
    upper: &Row,
    lower: &Row,
    xs: &[f64],
    rails: &[Box4],
    offset: Size,
    em: f64,
) -> Option<(usize, usize, f64)> {
    if upper.bbox[3] >= lower.bbox[1]
        || lower.bbox[1] - upper.bbox[3] > 0.8 * em
        || upper.tokens.len() != 1
    {
        return None;
    }
    let mut result = None;
    let closest = |x: f64| {
        (0..xs.len())
            .min_by(|&i, &j| (xs[i] - x).abs().total_cmp(&(xs[j] - x).abs()))
            .unwrap()
    };
    for &rail in rails {
        let y = geo::center(rail)[1] - offset[1];
        if !(upper.bbox[3]..=lower.bbox[1]).contains(&y) {
            continue;
        }
        let (l, r) = (rail[0] - offset[0], rail[2] - offset[0]);
        let (i, j) = (closest(l), closest(r));
        if j >= i + 2
            && j - i < xs.len() - 1
            && (xs[i] - l).abs() <= em
            && (xs[j] - r).abs() <= em
            && l <= upper.bbox[0]
            && upper.bbox[2] <= r
            && ((upper.bbox[0] + upper.bbox[2] - l - r) / 2.).abs() <= 0.5 * em
        {
            let next = (i, j, y);
            if result.is_some_and(|v| v != next) {
                return None;
            }
            result = Some(next);
        }
    }
    result
}
/// 标题若未在列内居中，则左端、中心或右端必须与每一行度量值对齐。
fn aligns(
    group: &[&Glyph],
    track: &[f64],
    cells: &[&Cell],
    glyphs: &HashMap<usize, &Glyph>,
    em: f64,
) -> bool {
    let anchor = |b: Box4| [b[0], (b[0] + b[2]) / 2., b[2]];
    let label = anchor(union(group.iter().map(|g| g.bbox)));
    if ((label[0] + label[2] - track[0] - track[1]) / 2.).abs() <= 0.7 * em {
        return true;
    }
    let mut valid = [true; 3];
    for c in cells {
        let Some(b) = crate::union(
            c.source_char_indices
                .iter()
                .filter_map(|i| glyphs.get(i).map(|g| g.bbox)),
        ) else {
            return false;
        };
        for (i, v) in anchor(b).into_iter().enumerate() {
            valid[i] &= (label[i] - v).abs() <= 0.4 * em
        }
    }
    valid.contains(&true)
}
/// 必须按整行认领，题名、注释及其他表格的已保护文字都不能再用作表头。
fn owners(lines: &[&Item], selected: &[Glyph], protected: &BTreeSet<i64>) -> Option<BTreeSet<i64>> {
    let ids = selected
        .iter()
        .map(|g| g.source_index)
        .collect::<BTreeSet<_>>();
    if ids.len() != selected.len() {
        return None;
    }
    let mut covered = BTreeSet::new();
    let mut owners = BTreeSet::new();
    for l in lines {
        let chars = l
            .chars
            .iter()
            .filter(|c| !c.text.trim().is_empty())
            .map(|c| c.char_idx)
            .collect::<BTreeSet<_>>();
        if chars.is_disjoint(&ids) {
            continue;
        }
        if protected.contains(&l.source_index)
            || !chars.is_subset(&ids)
            || !chars.is_disjoint(&covered)
            || regions::notes::CAPTION.is_match(&l.text)
            || regions::notes::explicit(&l.text)
        {
            return None;
        }
        covered.extend(chars);
        owners.insert(l.source_index);
    }
    (ids == covered).then_some(owners)
}
/// 在表顶上方一定距离内找紧邻的横线、列题和可选的分组标题。任一必要证据不成立时保留原表。
pub(super) fn recover(
    s: &Source,
    r: Region,
    body: &Native,
    protected: &BTreeSet<i64>,
    obstacles: &[Box4],
    fonts: bool,
) -> Option<Header> {
    if body.rows < 3 || body.cols < 3 {
        return None;
    }
    let measures = measures(body);
    if measures.len() < 2 {
        return None;
    }
    let [l, t, rgt, b] = geo::rotate(r.bbox, s.size, r.angle);
    let em = body.text.median_glyph_height;
    let y = (t - 3.2 * em).max(0.);
    if y >= t {
        return None;
    }
    let o = if matches!(r.angle, 90 | 270) {
        Orientation::Vertical
    } else {
        Orientation::Horizontal
    };
    let rails = s
        .drawings
        .iter()
        .filter(|d| d.orientation == o)
        .map(|d| geo::rotate(d.bbox, s.size, r.angle))
        .filter(|&p| (y..=t + 0.2 * em).contains(&geo::center(p)[1]) && rgt.min(p[2]) > l.max(p[0]))
        .collect::<Vec<_>>();
    if !rails.iter().any(|&p| {
        (geo::center(p)[1] - t).abs() <= 0.2 * em && rgt.min(p[2]) - l.max(p[0]) >= 0.95 * (rgt - l)
    }) {
        return None;
    }
    let xs = tracks(body, em)?;
    let bbox = geo::inverse([l, y, rgt, t], s.size, r.angle);
    let lines = s
        .lines
        .iter()
        .filter(|line| line.angle == r.angle && geo::nonempty(geo::intersection(line.bbox, bbox)))
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return None;
    }
    let search = Region { bbox, ..r };
    let native = region_text(search)?;
    let row = native.rows.last()?;
    let h = t - y;
    if row.bbox[3] < h - 0.45 * em || !(0.65 * em..=1.35 * em).contains(&height(row.bbox)) {
        return None;
    }
    let glyphs = native
        .glyphs
        .iter()
        .map(|g| (g.glyph_id, g))
        .collect::<HashMap<_, _>>();
    let groups = peers(row, &glyphs, &xs, em)?;
    if groups.len() < 3
        || (groups.len() as f64) < 0.65 * body.cols as f64
        || !measures.keys().all(|j| groups.contains_key(j))
    {
        return None;
    }
    let mut content = BTreeMap::new();
    for (&j, gs) in &groups {
        let value = cell::parts(gs, native.median_glyph_height, None)?
            .into_iter()
            .map(|p| p.0)
            .collect::<String>();
        content.insert(j, value);
    }
    if !content.values().any(|v| v.chars().any(ucd::is_alpha)) {
        return None;
    }
    let original = body
        .text
        .glyphs
        .iter()
        .map(|g| (g.source_index, g))
        .collect::<HashMap<_, _>>();
    if !measures
        .iter()
        .all(|(&j, cells)| aligns(&groups[&j], &xs[j..=j + 1], cells, &original, em))
    {
        return None;
    }
    let mut cells = vec![];
    let mut rows = vec![];
    let (top, peers_top) = if let Some(upper) =
        native.rows.len().checked_sub(2).map(|i| &native.rows[i])
        && let Some((start, end, split)) = partial(upper, row, &xs, &rails, [l, y], em)
    {
        let gs = upper
            .glyph_ids
            .iter()
            .map(|i| glyphs[i])
            .collect::<Vec<_>>();
        if !(start..end).all(|j| groups.contains_key(&j))
            || gs.iter().any(|g| g.writing_angle != Some(0))
            || !upper.tokens[0].text.chars().any(ucd::is_alpha)
        {
            return None;
        }
        let top = upper.bbox[1];
        cells.push(grid::cell(
            &Spec::new(0, start, 1, end - start, [xs[start], top, xs[end], split]),
            &gs,
            em,
        )?);
        for j in 0..body.cols {
            if !(start..end).contains(&j) {
                cells.push(grid::cell(
                    &Spec::new(0, j, 1, 1, [xs[j], top, xs[j + 1], split]),
                    &[],
                    em,
                )?)
            }
        }
        rows.push(upper.clone());
        (top, split)
    } else {
        let changes = measures
            .iter()
            .filter(|(j, v)| {
                let text = &content[j];
                !measured(text)
                    || !text.is_empty()
                        && text.chars().all(ucd::is_decimal)
                        && v.iter().all(|c| c.content.contains('.'))
            })
            .count();
        if changes * 2 <= measures.len() {
            return None;
        }
        (row.bbox[1], row.bbox[1])
    };
    for (j, p) in xs.windows(2).enumerate() {
        let spec = Spec::new(rows.len(), j, 1, 1, [p[0], peers_top, p[1], h]);
        cells.push(grid::cell(
            &spec,
            groups.get(&j).map_or(&[], Vec::as_slice),
            em,
        )?);
    }
    rows.push(row.clone());
    let selected = rows
        .iter()
        .flat_map(|v| &v.glyph_ids)
        .map(|i| glyphs[i].clone())
        .collect::<Vec<_>>();
    let lines = owners(&lines, &selected, protected)?;
    let header = geo::inverse([l, y + top, rgt, t], s.size, r.angle);
    if obstacles
        .iter()
        .any(|&p| geo::nonempty(geo::intersection(header, p)))
        || selected
            .iter()
            .any(|g| original.contains_key(&g.source_index))
    {
        return None;
    }
    let members = cells
        .iter()
        .flat_map(|c| c.source_char_indices.iter().copied())
        .collect();
    let result = Native {
        html: grid::html(rows.len(), &cells, |c| {
            docvortex_common::assets::escape_html(&c.content, false)
        }),
        rows: rows.len(),
        cols: body.cols,
        cells,
        text: Text {
            glyphs: selected,
            rows,
            ..native
        },
        source: body.source.clone(),
        confidence: body.confidence,
        diagnostics: body.diagnostics.clone(),
    };
    let html = styles::render(search, &result, fonts, false).ok()?;
    Some(Header {
        bbox: geo::inverse([l, y + top, rgt, b], s.size, r.angle),
        lines,
        html,
        members,
    })
}
