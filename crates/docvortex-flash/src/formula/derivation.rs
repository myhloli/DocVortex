//! 按等号与横线确定连续推导的多条基线。必须能把同一个原始行中跨行绘制的字符唯一分配给各式。
use super::*;
use lines::merge::intersects;
type Glyph<'a> = (&'a Char, Box4);
struct Piece<'a> {
    line: &'a Item,
    glyphs: Vec<Glyph<'a>>,
    b: Box4,
}
type Band<'a> = (Vec<Piece<'a>>, Box4);
/// 将一个原始行按最近的等号基线分割。任一字符距离过远则整行不参与。
fn partition<'a>(
    line: &'a Item,
    glyphs: &[Glyph<'a>],
    axis: &[f64],
    em: f64,
) -> Option<Vec<(usize, Piece<'a>)>> {
    let mut parts = BTreeMap::<usize, Vec<Glyph>>::new();
    for &(c, b) in glyphs {
        let y = cy(b);
        let (j, d) = axis
            .iter()
            .enumerate()
            .map(|(j, v)| (j, (v - y).abs()))
            .min_by(|a, b| a.1.total_cmp(&b.1))?;
        if d > 1.8 * em {
            return None;
        }
        parts.entry(j).or_default().push((c, b))
    }
    Some(
        parts
            .into_iter()
            .map(|(j, glyphs)| {
                let b = union(glyphs.iter().map(|g| g.1)).unwrap();
                (j, Piece { line, glyphs, b })
            })
            .collect(),
    )
}
/// 只保留包含同列等号并且分数线落入本行范围的连续链。
fn select<'a>(mut row: Vec<Piece<'a>>, x: f64, y: f64, em: f64, bars: &[Box4]) -> Option<Band<'a>> {
    row.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
    let mut chains: Vec<Vec<Piece>> = vec![];
    let mut right = 0.;
    for p in row {
        if chains.is_empty() || p.b[0] - right > 2. * em {
            chains.push(vec![]);
            right = p.b[2]
        }
        right = right.max(p.b[2]);
        chains.last_mut().unwrap().push(p)
    }
    let chain = chains.into_iter().find(|g| {
        g.iter()
            .flat_map(|p| &p.glyphs)
            .any(|(c, b)| c.text == "=" && (b[0] - x).abs() <= 0.5 * em)
    })?;
    let b = union(chain.iter().map(|v| v.b))?;
    bars.iter()
        .any(|&r| {
            b[0] <= r[0] && r[0] < r[2] && r[2] <= b[2] + 0.2 * em && (cy(r) - y).abs() < 0.4 * em
        })
        .then_some((chain, b))
}
/// 要求所有入选原行完整参与、至少有一个跨行原件、每个字形只出现一次。
fn ownership(
    bands: &[Band],
    counts: &HashMap<i64, usize>,
    barriers: &[Box4],
    lines: &[Item],
) -> Option<HashSet<i64>> {
    let mut used = HashMap::new();
    let mut seen = HashSet::new();
    for p in bands.iter().flat_map(|g| &g.0) {
        *used.entry(p.line.source_index).or_insert(0) += 1;
        if p.glyphs
            .iter()
            .any(|(c, _)| c.char_idx >= u32::MAX as usize || !seen.insert(c.char_idx))
        {
            return None;
        }
    }
    if !used.values().any(|&n| n > 1) || used.iter().any(|(i, n)| counts.get(i) != Some(n)) {
        return None;
    }
    let b = union(bands.iter().map(|p| p.1))?;
    if barriers.iter().any(|&r| intersects(b, r))
        || lines
            .iter()
            .any(|l| !used.contains_key(&l.source_index) && intersects(b, l.ink()))
    {
        return None;
    }
    Some(used.into_keys().collect())
}
/// 重建一个推导步骤，成员来源仍指向原文字；跨行拆开的片段只使用各自的字形内容。
fn emit(
    band: Band,
    counts: &HashMap<i64, usize>,
    size: Size,
    padding: f64,
    layout: bool,
) -> Result<Value> {
    let mut members = vec![];
    for p in band.0 {
        let mut m = p.line.clone();
        m.chars = p.glyphs.into_iter().map(|(c, _)| c.clone()).collect();
        if counts[&m.source_index] != 1 {
            m.text = m.chars.iter().map(|c| c.text.as_str()).collect();
            m.refresh_marker()
        }
        m.bbox = p.b;
        m.ink_bbox = Some(p.b);
        m.layout_glyph_ranges.clear();
        members.push(m)
    }
    let b = expand(band.1, padding);
    let parts = members.iter().map(|m| (m, m.bbox)).collect::<Vec<_>>();
    let mut out =
        block(&parts, size, 0, -1, false)?.ok_or_else(|| invalid("Empty equation row"))?;
    out["bbox"] = json!(b);
    out["_tight_output_bbox"] = json!(b);
    lines::retain_members(&mut out, members.iter(), layout);
    Ok(out)
}
/// 由最上方等号发起推导式恢复，遇到容器、独立文字、共享字形或行间相交时保留原文。
pub(crate) fn extract(
    lines: &mut Vec<Item>,
    rules: &[PdfDrawingLine],
    fixed: &[Box4],
    size: Size,
    layout: bool,
) -> Result<Vec<Value>> {
    let bars = rules
        .iter()
        .filter(|v| v.orientation == Orientation::Horizontal)
        .map(|v| v.bbox)
        .collect::<Vec<_>>();
    if bars.len() < 3 || lines.iter().filter(|l| l.text.contains('=')).count() < 3 {
        return Ok(vec![]);
    }
    let em = median(lines.iter().map(|l| l.height(l.bbox)).collect());
    if !lines
        .iter()
        .any(|l| height(l.bbox) > 3. * em && l.chars.len() > 1)
    {
        return Ok(vec![]);
    }
    let mut math = vec![];
    let mut anchors = vec![];
    for l in lines
        .iter()
        .filter(|l| l.angle == 0 && l.semantic_type.is_none() && !detached_prose(l))
    {
        let Some(glyphs) = l
            .chars
            .iter()
            .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty())
            .map(|c| Some((c, tight(c)?)))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        if glyphs.is_empty() {
            continue;
        }
        for &(c, b) in &glyphs {
            if c.text == "="
                && bars.iter().any(|&r| {
                    (0.4 * em..=0.5 * size[0]).contains(&width(r))
                        && r[0] > b[2]
                        && (cy(r) - cy(b)).abs() <= 0.4 * em
                })
            {
                anchors.push(b)
            }
        }
        math.push((l, glyphs))
    }
    if anchors.len() < 3 {
        return Ok(vec![]);
    }
    let barriers = fixed
        .iter()
        .copied()
        .chain(
            rules
                .iter()
                .filter(|r| r.orientation == Orientation::Vertical)
                .map(|r| r.bbox),
        )
        .collect::<Vec<_>>();
    let mut by_y = anchors.clone();
    by_y.sort_by(|a, b| cy(*a).total_cmp(&cy(*b)));
    anchors.sort_by(|a, b| a[1].total_cmp(&b[1]).then_with(|| a[0].total_cmp(&b[0])));
    let mut claimed = HashSet::new();
    let mut result = vec![];
    for anchor in anchors {
        let mut axis = vec![cy(anchor)];
        for &b in &by_y {
            if (b[0] - anchor[0]).abs() <= 0.5 * em
                && (2.2 * em..=5. * em).contains(&(cy(b) - axis.last().unwrap()))
            {
                axis.push(cy(b))
            }
        }
        if axis.len() < 3 {
            continue;
        }
        let mut counts = HashMap::new();
        let mut rows = axis.iter().map(|_| vec![]).collect::<Vec<_>>();
        for (l, g) in &math {
            if !claimed.contains(&l.source_index)
                && let Some(parts) = partition(l, g, &axis, em)
            {
                counts.insert(l.source_index, parts.len());
                for (i, p) in parts {
                    rows[i].push(p)
                }
            }
        }
        let Some(bands) = rows
            .into_iter()
            .zip(axis)
            .map(|(row, y)| select(row, anchor[0], y, em, &bars))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let gap = bands
            .windows(2)
            .map(|p| p[1].1[1] - p[0].1[3])
            .reduce(f64::min)
            .unwrap();
        if gap <= 0. {
            continue;
        }
        let Some(ids) = ownership(&bands, &counts, &barriers, lines) else {
            continue;
        };
        for band in bands {
            result.push(emit(band, &counts, size, (gap / 3.).min(0.5), layout)?)
        }
        claimed.extend(ids);
    }
    lines.retain(|l| !claimed.contains(&l.source_index));
    Ok(result)
}
