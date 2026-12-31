//! 同一原始视觉行中的编号与混合字体是公式独立成块的第一层证据。
use super::*;
/// 单个右端编号与其左侧混合字体构成一行，邻近还存在未纳入的短片段时留给空间分类。
pub(crate) fn split(ls: &[Item], tables: &[Box4], size: Size) -> Result<Blocks> {
    let mut groups = indexmap::IndexMap::<_, Vec<Row>>::new();
    for (i, l) in ls.iter().enumerate() {
        if l.split_from_row
            && let Some(id) = l.visual_row_id
        {
            groups
                .entry((l.angle, id))
                .or_default()
                .push(Row::at(i, l, size))
        }
    }
    let mut blocks = vec![];
    let mut used = Claimed::new();
    for ((angle, _), rows) in groups {
        if rows.len() < 3 {
            continue;
        }
        let mut markers = rows.iter().filter(|r| marker(&r.line.text).is_some());
        let (Some(tag), None) = (markers.next(), markers.next()) else {
            continue;
        };
        let body = rows
            .iter()
            .copied()
            .filter(|r| r.i != tag.i)
            .collect::<Vec<_>>();
        if rows
            .iter()
            .any(|r| tables.iter().any(|&v| intersects(r.line.bbox, v)))
            || body.iter().any(|r| cx(r.b) >= tag.b[0])
        {
            continue;
        }
        let h = median(rows.iter().map(|r| r.h).collect());
        let y = median(rows.iter().map(|r| cy(r.b)).collect());
        if rows.iter().any(|r| (cy(r.b) - y).abs() > 0.75 * h) {
            continue;
        }
        let fonts = body
            .iter()
            .filter_map(|r| r.line.font_signature.as_ref())
            .collect::<HashSet<_>>();
        if fonts.len() < 2
            && !body
                .iter()
                .any(|r| r.line.compact_formula_cluster || r.line.font_coverage < 0.8)
        {
            continue;
        }
        let b = bounds(&body);
        let limit = (0.65 * width(b).max(0.1)).max(3. * h);
        if ls.iter().enumerate().any(|(i, l)| {
            if l.angle != angle || rows.iter().any(|r| r.i == i) {
                return false;
            }
            let s = l.local(size);
            s[1].max(b[1]) - s[3].min(b[3]) <= 0.75 * h
                && width(s) <= limit
                && s[0].max(b[0]) - s[2].min(b[2]) <= h
        }) {
            continue;
        }
        if margin(bounds(&rows), size[usize::from(!matches!(angle, 90 | 270))]) {
            continue;
        }
        if let Some(v) = block(&pairs(&rows), size, angle, tag.line.source_index, true)? {
            used.extend(rows.iter().map(|r| r.line.source_index));
            blocks.push(v)
        }
    }
    Ok((blocks, used))
}
/// 混合字体正文提供上下边界，居中的运算行要同时避开表格和自然语言。
pub(crate) fn mixed(ls: &[Item], exclude: &Claimed, tables: &[Box4], size: Size) -> Result<Blocks> {
    let mut result = Blocks::default();
    for (angle, mut rows) in lines::oriented(ls, size) {
        rows.retain(|r| {
            !exclude.contains(&r.line.source_index)
                && r.line.semantic_type.is_none()
                && !r.line.paragraph_formula_context
        });
        let w = size[usize::from(matches!(angle, 90 | 270))];
        let body = rows
            .iter()
            .filter(|r| r.width() >= 0.5 * w && prose_prefix(&r.line.text))
            .collect::<Vec<_>>();
        if body
            .iter()
            .filter(|r| r.line.font_coverage < 0.75)
            .nth(1)
            .is_none()
        {
            continue;
        }
        let h = median(body.iter().map(|r| r.h).collect());
        let x = median(body.iter().map(|r| r.b[0]).collect());
        let right = median(body.iter().map(|r| r.b[2]).collect());
        let span = right - x;
        let mut barriers = rows
            .iter()
            .filter(|r| {
                prose_prefix(&r.line.text)
                    && (r.width() >= 0.5 * span
                        || han(&r.line.text) >= 2
                        || roles::cyrillic(&roles::residue(&r.line.text), false)
                            .nth(1)
                            .is_some())
            })
            .collect::<Vec<_>>();
        barriers.sort_by(|a, b| a.b[1].total_cmp(&b.b[1]));
        for ab in barriers.windows(2) {
            let (a, b) = (ab[0], ab[1]);
            let (top, end) = (a.b[3], b.b[1]);
            if !(0.6 * h..=8. * h).contains(&(end - top)) {
                continue;
            }
            let members = rows
                .iter()
                .copied()
                .filter(|r| {
                    let id = r.line.source_index;
                    id != a.line.source_index
                        && id != b.line.source_index
                        && !result.1.contains(&id)
                        && r.b[1] >= top - 0.2 * h
                        && r.b[3] <= end + 0.2 * h
                        && r.b[0] >= x
                        && r.b[2] <= right
                })
                .collect::<Vec<_>>();
            if members.is_empty() {
                continue;
            }
            let b = bounds(&members);
            let t = members
                .iter()
                .map(|r| r.line.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            if !re!(r"[=∑∫√≤≥<>]").is_match(&t)
                || han(&t) >= 2
                || word_count(&t, 4) >= 2
                || !(0.15 * span..=0.8 * span).contains(&width(b))
                || (cx(b) - 0.5 * (x + right)).abs() > 0.1 * span
                || members.iter().any(|r| {
                    tables
                        .iter()
                        .any(|&v| geo::overlap(r.line.bbox, v, true) > 0.)
                })
            {
                continue;
            }
            claim(
                &mut result,
                &members,
                size,
                angle,
                members[0].line.source_index,
            )?;
        }
    }
    Ok(result)
}
/// 编号前的短算式有明显等号及二元运算时单独物化，编号本身仍保留为独立来源。
pub(crate) fn anchored(
    ls: &[Item],
    exclude: &Claimed,
    tables: &[Box4],
    size: Size,
) -> Result<Blocks> {
    let mut result = Blocks::default();
    let w = size[0];
    for (i, tag) in ls
        .iter()
        .enumerate()
        .filter(|(_, l)| l.angle == 0 && !exclude.contains(&l.source_index) && leader(&l.text))
    {
        let h = tag.effective_height.max(1.);
        let members = ls
            .iter()
            .enumerate()
            .filter(|(j, l)| {
                i != *j
                    && !exclude.contains(&l.source_index)
                    && l.angle == 0
                    && !result.1.contains(&l.source_index)
                    && l.semantic_type.is_none()
                    && (cy(l.bbox) - cy(tag.bbox)).abs() <= 0.65 * h
                    && l.bbox[2] < tag.bbox[0]
                    && tag.bbox[0] - l.bbox[2] <= 16. * h
            })
            .map(|(j, l)| Row::at(j, l, size))
            .collect::<Vec<_>>();
        if members.is_empty() {
            continue;
        }
        let b = bounds(&members);
        if !members.iter().any(|r| r.line.text.contains('='))
            || !members
                .iter()
                .any(|r| re!(r"[+−*/×÷-]").is_match(&r.line.text))
            || members
                .iter()
                .any(|r| re!(r"[㐀-鿿]|[A-Za-z]{4,}").is_match(&r.line.text))
            || !(0.08 * w..=0.6 * w).contains(&width(b))
            || (cx(b) - 0.5 * w).abs() > 0.2 * w
            || height(b) > 2. * h
            || tables.iter().any(|&v| intersects(b, v))
        {
            continue;
        }
        claim(&mut result, &members, size, 0, members[0].line.source_index)?;
    }
    Ok(result)
}
