//! 标题角色裁定后分两步合并。第一步要求原行分段可还原，第二步用邻行判定两端对齐。
use super::*;
use unicode_normalization::UnicodeNormalization;
/// 检查同字体的密排双段或同族的短编号加长正文；只有后者可以跨五个字高的空白。
fn pair(rows: &[Row], size: Size) -> (bool, bool) {
    let [a, b] = rows else { return (false, false) };
    let (x, y) = (a.line, b.line);
    if x.semantic_type.is_some()
        || x.font_signature.is_none()
        || y.font_signature.is_none()
        || x.run_index.min(y.run_index) != 0
        || x.run_index.max(y.run_index) != 1
    {
        return (false, false);
    }
    let limit = x.font_coverage.min(y.font_coverage);
    let h = a.h.max(b.h);
    let u = geo::union_pair(a.b, b.b);
    let dense = limit >= 0.75
        && x.font_signature == y.font_signature
        && ((a.b[2] - a.b[0]) + (b.b[2] - b.b[0])) / (u[2] - u[0]).max(0.1) >= 0.85;
    let w = size[usize::from(matches!(x.angle, 90 | 270))];
    let sparse = limit >= 0.7
        && x.same_family(y)
        && a.b[2] - a.b[0] <= 2. * h
        && b.b[2] - b.b[0] >= 0.3 * w
        && b.b[0] - a.b[2] > 3. * h
        && b.b[0] - a.b[2] <= 5. * h;
    (dense, sparse)
}
/// 标题身份明确后，同一视觉行内的同类片段可按转正坐标拼回。
pub(crate) fn headings(mut ls: Vec<Item>, size: Size) -> Result<Vec<Item>> {
    let mut groups = IndexMap::<_, Vec<Row>>::new();
    for (i, l) in ls.iter().enumerate() {
        if let Some(id) = l.visual_row_id {
            groups
                .entry((l.angle, id))
                .or_default()
                .push(Row::at(i, l, size))
        }
    }
    let mut used = HashSet::new();
    let mut extra = vec![];
    for mut rows in groups.into_values() {
        let f = rows[0].line;
        if rows.len() < 2
            || rows.iter().any(|r| {
                !r.line.split_from_row
                    || r.line.preserve_split_boundary
                    || r.line.semantic_type != f.semantic_type
            })
        {
            continue;
        }
        rows.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]).then_with(|| a.cmp(b)));
        let (dense, sparse) = pair(&rows, size);
        if f.semantic_type.as_deref() != Some("paragraph_title")
            && !(f.semantic_type.is_none()
                && (dense
                    || sparse
                    || rows
                        .iter()
                        .any(|r| r.line.font_signature != f.font_signature)))
        {
            continue;
        }
        let max = if sparse { 5. } else { 3. };
        if rows.windows(2).any(|pair| {
            let (a, b) = (pair[0], pair[1]);
            !aligned(a.b, a.h, b.b, b.h, Some(max * a.h.max(b.h)))
        }) {
            continue;
        }
        extra.push(dense::collapse(&rows, size)?);
        used.extend(rows.iter().map(|r| r.line.source_index));
    }
    ls.retain(|l| !used.contains(&l.source_index));
    ls.append(&mut extra);
    sort(&mut ls, size);
    numbered(ls, size)
}
/// 对识别为章节的独立序号，按距离和上缘选择同向同排题名。
fn numbered(mut ls: Vec<Item>, size: Size) -> Result<Vec<Item>> {
    let rows = ls
        .iter()
        .enumerate()
        .filter(|(_, l)| l.semantic_type.as_deref() == Some("paragraph_title"))
        .map(|(i, l)| Row::at(i, l, size))
        .collect::<Vec<_>>();
    let mut used = HashSet::new();
    let mut extra = vec![];
    for &r in &rows {
        if used.contains(&r.line.source_index)
            || !re!(r"^\d+(?:\s*\.\s*\d+)*\.?$").is_match(
                r.line
                    .text
                    .nfkc()
                    .collect::<String>()
                    .trim_matches(ucd::is_space),
            )
        {
            continue;
        }
        if let Some(&s) = rows
            .iter()
            .filter(|s| {
                s.i != r.i
                    && !used.contains(&s.line.source_index)
                    && s.line.angle == r.line.angle
                    && s.b[0] >= r.b[2]
                    && s.b[0] - r.b[2] <= 4. * r.h
                    && geo::axis_overlap(r.b, s.b, 1, true) >= 0.5
            })
            .min_by(|a, b| {
                (a.b[0] - r.b[2])
                    .total_cmp(&(b.b[0] - r.b[2]))
                    .then(a.b[1].total_cmp(&b.b[1]))
            })
        {
            extra.push(dense::collapse(&[r, s], size)?);
            used.extend([r.line.source_index, s.line.source_index]);
        }
    }
    ls.retain(|l| !used.contains(&l.source_index));
    ls.append(&mut extra);
    sort(&mut ls, size);
    Ok(ls)
}
/// 只用本行下方一个字高内的完整行支持两端对齐。共享原行时允许更宽的左边距。
fn supported(
    a: Row,
    b: Row,
    bounds: Box4,
    h: f64,
    shared: bool,
    ordered: &[(f64, usize)],
    rows: &[Row],
) -> bool {
    let bottom = a.b[3].max(b.b[3]);
    let start = ordered.partition_point(|v| v.0 <= bottom);
    ordered[start..]
        .iter()
        .take_while(|v| v.0 - bottom <= h)
        .any(|&(top, i)| {
            let c = rows[i].line.bbox;
            i != a.i
                && i != b.i
                && top - bottom > 0.
                && (c[0] - bounds[0]).abs() < (if shared { 1.5 } else { 1. }) * h
                && c[2] >= bounds[2] - h
        })
}
/// 同向同类行只需要检查题注、表格和句尾屏障，几何未直接相接时再查询原行与下方支持。
fn connected_groups<'a>(rows: &[Row<'a>], size: Size, tables: &[Box4]) -> Vec<Vec<Row<'a>>> {
    let evidence = layout::evidence(rows.iter().map(|r| r.line), size, 0, tables);
    let mut ordered = rows
        .iter()
        .map(|r| (r.line.bbox[1], r.i))
        .collect::<Vec<_>>();
    ordered.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut physical = HashMap::new();
    for r in rows {
        if let Some(id) = r.line.visual_row_id {
            let entry = physical.entry((r.line.angle, id)).or_insert((true, r.b));
            entry.0 &= r.line.text.chars().any(ucd::is_alpha);
            entry.1 = geo::union_pair(entry.1, r.b)
        }
    }
    components(rows, true, |a, b| {
        let (x, y) = (a.line, b.line);
        if x.semantic_type.is_some()
            || caption(&[a, b])
            || x.source_index.abs_diff(y.source_index) > 1
                && (x.paragraph_terminal && x.text.ends_with('▲')
                    || y.paragraph_terminal && y.text.ends_with('▲'))
            || crosses(x.bbox, y.bbox, tables)
        {
            return false;
        }
        let (h, hi) = (a.h.min(b.h), a.h.max(b.h));
        let g = gap(a.b, b.b);
        if h > 0.
            && hi / h <= 1.6
            && overlap(a.b, b.b) >= 0.7
            && (-0.2 * hi..=(0.35 * hi).max(2.)).contains(&g)
        {
            return true;
        }
        if x.angle != 0
            || x.font_signature != y.font_signature
            || x.paragraph_group != y.paragraph_group
            || (geo::center(a.b)[1] - geo::center(b.b)[1]).abs() >= 0.2 * h
            || g < 0.
        {
            return false;
        }
        let shared = x
            .visual_row_id
            .filter(|&id| Some(id) == y.visual_row_id)
            .and_then(|id| physical.get(&(0, id)))
            .filter(|v| v.0);
        let bounds = shared.map_or_else(|| geo::union_pair(a.b, b.b), |v| v.1);
        g <= (if shared.is_some() { 3. } else { 2. }) * h
            && !evidence.separated(a.b, b.b)
            && supported(a, b, bounds, h, shared.is_some(), &ordered, rows)
    })
}
/// 按原始顺序决定连接分量，最终统一依照视觉行排序。
pub(crate) fn prose(ls: Vec<Item>, size: Size, tables: &[Box4]) -> Result<Vec<Item>> {
    if ls.len() < 2 {
        return Ok(ls);
    }
    joined(ls, size, |rows| connected_groups(rows, size, tables))
}
