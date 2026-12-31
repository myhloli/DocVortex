//! 右端短编号只作为锚点，按实际字墨建立连续分量，拒绝正文、表格及多解候选。
use super::*;
/// 宽自然语言和高覆盖率的非运算词组都形成公式边界。
fn is_body(l: &Item, w: f64) -> bool {
    if !display_prose(&l.text) {
        return false;
    }
    let n = word_count(&l.text, 3);
    n >= 2 && l.font_coverage >= 0.75 && !operator(&l.text)
        || roles::prose(&l.text, 3)
            && (width(l.bbox) >= 0.6 * w
                || n >= 3
                || han(&l.text) >= 3
                || re!(r"(?i)\b(?:where|with|when|which|the|this|these|is|are|from|that|then)\b")
                    .is_match(&l.text))
}
/// 限制栏右侧编号的字符、宽度及对齐程度，口径兼容扫描字体所用替代括号。
fn numbered(l: &Item, right: f64, h: f64) -> bool {
    let t = l.text.trim_matches(ucd::is_space);
    (2..=8).contains(&t.chars().count())
        && !t.contains(ucd::is_space)
        && t.contains(ucd::is_decimal)
        && !t.starts_with(ucd::is_digit)
        && !t.ends_with(ucd::is_digit)
        && (marker(t).is_some()
            || re!(r"^[^A-Za-z0-9][A-Za-z]?[.]?\d+(?:[.\-]\d+)*[^A-Za-z0-9]$").is_match(t))
        && (l.bbox[2] - right).abs() < 1.5 * h
        && width(l.bbox) <= 4. * h
}
/// 从第一个未访问片段深度扩展，成员发现顺序会传给公式来源清单。
fn groups<'a>(near: &[Row<'a>], h: f64) -> Vec<Vec<Row<'a>>> {
    let mut pending = (0..near.len()).collect::<BTreeSet<_>>();
    let mut groups = vec![];
    while let Some(first) = pending.pop_first() {
        let mut group = vec![near[first]];
        let mut stack = vec![first];
        while let Some(i) = stack.pop() {
            let b = near[i].b;
            pending.retain(|&j| {
                let a = near[j].b;
                if gap(b, a, 1) <= 0.8 * h && geo::axis_overlap(b, a, 0, true) > 0.1
                    || gap(b, a, 0) <= 3. * h && geo::axis_overlap(b, a, 1, true) > 0.15
                {
                    group.push(near[j]);
                    stack.push(j);
                    false
                } else {
                    true
                }
            })
        }
        groups.push(group)
    }
    groups
}
/// 算子、变量字形、真实分数线或多行结构，至少存在一种才能接入右端编号。
fn math(rows: &[Row], b: Box4, h: f64, rules: &[PdfDrawingLine]) -> bool {
    rows.iter().any(|r| operator(&r.line.text))
        || rows.iter().any(|r| {
            let l = r.line;
            l.font_signature
                .as_ref()
                .is_some_and(|v| v.1 & 64 != 0 || l.font_coverage < 0.75)
                && !display_prose(&l.text)
                && re!(r"\b[A-Za-z]{1,2}\b")
                    .find_iter(&l.text)
                    .nth(2)
                    .is_some()
        })
        || rules.iter().any(|d| {
            d.orientation == Orientation::Horizontal
                && b[0] <= d.bbox[0]
                && d.bbox[0] < d.bbox[2]
                && d.bbox[2] <= b[2]
                && b[1] < d.bbox[1]
                && d.bbox[1] < b[3]
        })
        || (rows.len() >= 3 || rows.iter().any(|r| r.line.compact_formula_cluster))
            && height(b) >= 1.3 * h
}
/// 对正文栏边缘的短编号逐个寻找唯一最近公式分量，保护另一侧的同排正文。
pub(crate) fn spatial(
    ls: &[Item],
    tables: &[Box4],
    size: Size,
    rules: &[PdfDrawingLine],
) -> Result<Blocks> {
    let prose = ls
        .iter()
        .filter(|l| l.angle == 0 && l.text.chars().count() >= 25 && roles::prose(&l.text, 3));
    let layout = layout::evidence(prose, size, 0, tables);
    let mut result = Blocks::default();
    for lane in layout.lanes {
        let h = median(lane.rows.iter().map(|r| r.h).collect());
        let local = ls
            .iter()
            .enumerate()
            .filter(|(_, l)| {
                l.angle == 0
                    && l.paragraph_group.is_none()
                    && l.semantic_type.is_none()
                    && lane.left - h <= l.bbox[0]
                    && l.bbox[2] <= lane.right + h
            })
            .map(|(i, l)| ink_row(i, l, size))
            .collect::<Vec<_>>();
        let markers = local
            .iter()
            .filter(|r| numbered(r.line, lane.right, h))
            .map(|r| r.i)
            .collect::<HashSet<_>>();
        if markers.is_empty() {
            continue;
        }
        let bodies = local
            .iter()
            .filter(|r| is_body(r.line, lane.right - lane.left))
            .map(|r| r.i)
            .collect::<HashSet<_>>();
        for &tag in local.iter().filter(|r| markers.contains(&r.i)) {
            if result.1.contains(&tag.line.source_index) {
                continue;
            }
            let near = local
                .iter()
                .copied()
                .filter(|r| {
                    !result.1.contains(&r.line.source_index)
                        && !markers.contains(&r.i)
                        && !bodies.contains(&r.i)
                        && r.b[3] >= tag.b[1] - 4.5 * h
                        && r.b[1] <= tag.b[3] + 1.1 * h
                })
                .collect::<Vec<_>>();
            let mut candidates = vec![];
            for rows in groups(&near, h) {
                let b = bounds(&rows);
                let dy = gap(b, tag.b, 1);
                if b[2] >= tag.b[0] + h && b[3] > tag.b[1]
                    || width(b) < 3. * h
                    || dy > 2. * h
                    || height(b) > 6. * h
                    || tables.iter().any(|&v| intersects(b, v))
                    || local
                        .iter()
                        .any(|r| bodies.contains(&r.i) && geo::axis_overlap(b, r.b, 1, true) > 0.1)
                    || !math(&rows, b, h, rules)
                {
                    continue;
                }
                candidates.push((dy, rows))
            }
            candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
            if candidates.is_empty()
                || candidates.len() > 1 && (candidates[0].0 - candidates[1].0).abs() < 0.25 * h
            {
                continue;
            }
            let mut rows = candidates.remove(0).1;
            rows.push(tag);
            if let Some(mut v) = block(&pairs(&rows), size, 0, tag.line.source_index, true)? {
                v["_spatial_display_band"] = json!(true);
                result.0.push(v);
                result.1.extend(rows.iter().map(|r| r.line.source_index))
            }
        }
    }
    Ok(result)
}
