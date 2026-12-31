//! 在原始页坐标判定公式区域归属，在局部坐标判定字形角色，最后映射回页坐标。
use super::tokens::Cell;
use super::*;
use ScriptRole::{Body, Sub, Sup};
use docvortex_core::{median, rule_text};
/// 将分子、分母从脚标候选中剔除；横线证据和各方向字形共用同一转正规则。
pub(crate) fn fractions(
    size: Size,
    g: &PdfPageTextGeometry,
    drawings: &[PdfDrawingLine],
    angle: i32,
) -> Result<HashSet<usize>> {
    if drawings.is_empty() || g.chars.is_empty() {
        return Ok(HashSet::new());
    }
    let rules = drawings
        .iter()
        .filter_map(|d| geo::normalize(Some(d.bbox), true).map(|b| geo::rotate(b, size, angle)))
        .collect::<Vec<_>>();
    fraction_members(size, g, g.chars.iter(), &rules, angle)
}
/// 表格内同一组分式横线可重用于每个单元，字符统计仅包含本单元的可见字。
pub(crate) fn fraction_members<'a>(
    size: Size,
    g: &PdfPageTextGeometry,
    chars: impl Iterator<Item = &'a Char>,
    rules: &[Box4],
    angle: i32,
) -> Result<HashSet<usize>> {
    if rules.is_empty() {
        return Ok(HashSet::new());
    }
    let mut ids = vec![];
    let mut records = vec![];
    let mut heights = vec![];
    for c in chars {
        if !lines::printable(&c.text) {
            continue;
        }
        let Some(&bbox) = g.tight_bboxes.get(&c.char_idx) else {
            continue;
        };
        let b = geo::rotate(bbox, size, angle);
        ids.push(c.char_idx);
        records.push((
            b,
            !c.text.is_empty()
                && c.text
                    .chars()
                    .all(|x| ucd::is_alpha(x) || ucd::is_numeric(x)),
        ));
        if b[3] > b[1] {
            heights.push(b[3] - b[1])
        }
    }
    if records.is_empty() {
        return Ok(HashSet::new());
    }
    if heights.is_empty() {
        return Err(invalid("no median for empty data"));
    }
    Ok(
        rule_text::fraction_members(&records, rules, median(heights))
            .into_iter()
            .map(|i| ids[i])
            .collect(),
    )
}
/// 对一段公式或非公式文字判别脚标，返回可见正文计数作为后续回写置信度。
fn classify(
    chars: &[Char],
    cells: &[Cell],
    g: &PdfPageTextGeometry,
    formula: bool,
) -> Result<(Vec<ScriptRole>, usize)> {
    let raw = classify_char_script_roles(chars, g, &HashSet::new())?;
    let mut roles = tokens::refine(chars, cells, g, &raw, formula);
    if !formula && roles.iter().any(|&v| v != Body) {
        roles[..tokens::drop_cap(cells)].fill(Body)
    }
    let mut count = 0;
    let mut body: Option<f64> = None;
    let mut marked: Option<f64> = None;
    for (&v, x) in roles.iter().zip(cells) {
        if !lines::printable(x.text) {
            continue;
        }
        if v == Body && x.alnum {
            count += 1
        }
        if let Some(b) = x.b {
            let target = if v == Body { &mut body } else { &mut marked };
            let h = b[3] - b[1];
            *target = Some(target.map_or(h, |prev| prev.max(h)))
        }
    }
    if formula && (count == 0 || !body.is_some_and(|h| marked.is_none_or(|x| h >= 1.1 * x))) {
        roles.fill(Body)
    }
    Ok((roles, count))
}
#[derive(Default, Clone, Copy)]
struct Mark {
    role: ScriptRole,
    count: usize,
    formula: bool,
}
/// 同一公式区域的连续字形单独分类；行内修复和分式保护分别覆盖普通几何推断。
fn classify_line(
    line: &Item,
    chars: &[Char],
    g: &PdfPageTextGeometry,
    size: Size,
    fractions: &HashSet<usize>,
) -> Result<Vec<Mark>> {
    let angle = line.angle.rem_euclid(360);
    let regions = line
        .inline_math_regions
        .iter()
        .filter_map(|&b| geo::normalize(Some(b), true))
        .collect::<Vec<_>>();
    let membership = chars
        .iter()
        .map(|c| {
            g.tight_bboxes.get(&c.char_idx).and_then(|&b| {
                regions
                    .iter()
                    .position(|&v| geo::contains(v, geo::center(b)))
            })
        })
        .collect::<Vec<_>>();
    let mut local = PdfPageTextGeometry::default();
    let (mut input, mut geometry) = (chars, g);
    if angle != 0 {
        for ch in chars {
            let mut c = ch.clone();
            if let Some(b) = geo::normalize(Some(c.bbox.0), true) {
                c.bbox.0 = geo::rotate(b, size, angle)
            }
            if let Some(&b) = g.tight_bboxes.get(&c.char_idx) {
                local
                    .tight_bboxes
                    .insert(c.char_idx, geo::rotate(b, size, angle));
            }
            if let Some(&p) = g.origins.get(&c.char_idx) {
                local
                    .origins
                    .insert(c.char_idx, geo::rotate_point(p, size, angle));
            }
            local.chars.push(c);
        }
        input = &local.chars;
        geometry = &local;
    }
    let cells = input
        .iter()
        .map(|c| Cell::new(c, geometry))
        .collect::<Vec<_>>();
    let mut marks = Vec::with_capacity(chars.len());
    let mut start = 0;
    while start < chars.len() {
        let mut end = start + 1;
        while end < chars.len() && membership[start] == membership[end] {
            end += 1
        }
        let formula = membership[start].is_some();
        let (roles, count) = classify(&input[start..end], &cells[start..end], geometry, formula)?;
        marks.extend(roles.into_iter().map(|role| Mark {
            role,
            count,
            formula,
        }));
        start = end;
    }
    if line.compact_formula_cluster || line.restored_inline_cluster && !regions.is_empty() {
        for (m, role) in marks
            .iter_mut()
            .zip(tokens::strong(input, &cells, geometry)?)
        {
            m.role = role
        }
    }
    for (c, m) in chars.iter().zip(&mut marks) {
        if let Some((_, v)) = line
            .interior_scripts
            .iter()
            .rev()
            .find(|(i, _)| *i == c.char_idx)
        {
            m.role = *v
        }
        if fractions.contains(&c.char_idx) {
            m.role = Body
        }
    }
    Ok(marks)
}
/// 紧凑文本合并相邻同角色字形，以物理墨迹范围和原坐标回报可投影的脚标。
fn payload(
    line: &Item,
    g: &PdfPageTextGeometry,
    size: Size,
    fraction: &HashSet<usize>,
    excluded: &[Box4],
) -> Result<Option<PdfTextScriptLine>> {
    let chars = ordered(line);
    if chars.is_empty() {
        return Ok(None);
    }
    let marks = classify_line(line, &chars, g, size, fraction)?;
    let mut text = String::new();
    let mut compact = vec![];
    for (c, mark) in chars.iter().zip(marks) {
        let s = normalize(&c.text);
        compact.extend(std::iter::repeat_n(
            (mark, g.tight_bboxes.get(&c.char_idx).copied()),
            s.chars().count(),
        ));
        text.push_str(&s);
    }
    if text.is_empty() {
        return Ok(None);
    }
    let mut script_ranges = vec![];
    let mut start = 0;
    while start < compact.len() {
        let role = compact[start].0.role;
        let mut end = start + 1;
        while end < compact.len() && compact[end].0.role == role {
            end += 1
        }
        let part = &compact[start..end];
        if matches!(role, Sup | Sub)
            && let Some(bbox) = part.iter().filter_map(|x| x.1).reduce(geo::union_pair)
            && !excluded
                .iter()
                .any(|&b| geo::contains(b, geo::center(bbox)))
        {
            script_ranges.push(PdfTextScriptRange {
                start,
                end,
                style: if role == Sup {
                    Style::Superscript
                } else {
                    Style::Subscript
                },
                bbox,
                stable_body_count: part.iter().map(|x| x.0.count).max().unwrap_or(0),
                formula_region: part.iter().any(|x| x.0.formula),
            })
        }
        start = end
    }
    Ok(Some(PdfTextScriptLine {
        bbox: line.bbox,
        text,
        script_ranges,
        source_index: line.source_index,
        angle: line.angle.rem_euclid(360),
    }))
}
/// 分式成员按方向缓存，同一页内按视觉合并后的行序构建证据。
pub(crate) fn detect(
    lines: &[Item],
    size: Size,
    g: &PdfPageTextGeometry,
    drawings: &[PdfDrawingLine],
    excluded: &[Box4],
) -> Result<Vec<PdfTextScriptLine>> {
    let mut by_angle = HashMap::new();
    let mut result = vec![];
    for line in lines {
        let angle = line.angle.rem_euclid(360);
        if let std::collections::hash_map::Entry::Vacant(e) = by_angle.entry(angle) {
            e.insert(fractions(size, g, drawings, angle)?);
        }
        if let Some(row) = payload(line, g, size, &by_angle[&angle], excluded)? {
            result.push(row)
        }
    }
    Ok(result)
}

/// 表内只需原字顺序上的角色，无需生成段落级的区间和置信度。
pub(crate) fn cell_roles(
    line: &Item,
    chars: &[Char],
    g: &PdfPageTextGeometry,
    size: Size,
    fractions: &HashSet<usize>,
) -> Result<Vec<ScriptRole>> {
    Ok(classify_line(line, chars, g, size, fractions)?
        .into_iter()
        .map(|m| m.role)
        .collect())
}
