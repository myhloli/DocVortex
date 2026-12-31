//! 以未完成条目和出版信息判断跨页续文的最远延伸范围。
use super::*;
/// 末行有悬挂缩进且没有终止标点时，可为下一页提供排版证据。
pub(super) fn tail(p: &Prepared) -> Option<&Item> {
    let &[left, top, right, bottom] = p.references.last()?;
    let lines = p
        .lines
        .iter()
        .filter(|l| {
            l.angle == 0
                && !l.caption_start
                && matches!(l.semantic_type.as_deref(), None | Some("text"))
                && (left..right).contains(&cx(l.bbox))
                && (top..=bottom).contains(&cy(l.bbox))
        })
        .collect::<Vec<_>>();
    if lines.len() < 2 {
        return None;
    }
    let last = *lines.iter().rev().max_by(|a, b| {
        a.bbox[1]
            .total_cmp(&b.bbox[1])
            .then(a.bbox[0].total_cmp(&b.bbox[0]))
    })?;
    let indent = last.bbox[0] - lines.iter().map(|l| l.bbox[0]).min_by(f64::total_cmp)?;
    let h = em(last);
    ((0.45 * h..=4. * h).contains(&indent)
        && !last
            .text
            .trim_end_matches(ucd::is_space)
            .ends_with(['.', '。', '!', '?', '！', '？']))
    .then_some(last)
}
/// 检查姓氏后接大写首字母及首字母前置两种常见文献署名。
fn initial(t: &str) -> bool {
    re!(r"^(?:[\p{L}\p{Nl}\p{No}][\p{L}\p{N}_’'-]+(?:\s+[\p{L}\p{N}_’'-]+){0,2},\s*[A-Z][.\s,–-]|(?:[A-Z]\.\s*){1,3}[\p{L}\p{Nl}\p{No}][\p{L}\p{N}_’'-]+)").is_match(t)
}
/// 判断作者名后是否有独立的年份括号。
fn dated(t: &str) -> bool {
    re!(r"^[\p{L}\p{Nl}\p{No}][^.;:!?]{0,90}?\s*\(\s*(?:18|19|20)\d{2}[a-z]?\s*\)").is_match(t)
}
/// 合并同行片段的下边界。
fn bottom_of(row: &[&Item]) -> f64 {
    row.iter()
        .map(|l| l.bbox[3])
        .max_by(f64::total_cmp)
        .unwrap()
}
/// 在图表、标题和出版年份的约束下延续文献；缺乏足够年份证据时逐行验证。
pub(super) fn bottom(
    members: &[&Item],
    p: &Prepared,
    left: f64,
    right: f64,
    tail: Option<&Item>,
) -> Option<f64> {
    let top = 0.055 * p.size[1];
    let floor = 0.94 * p.size[1];
    let mut limit = members
        .iter()
        .filter(|l| l.bbox[1] >= top && (l.caption_start || reference_heading(&l.text) || title(l)))
        .map(|l| l.bbox[1])
        .fold(floor, f64::min);
    for block in &p.fixed {
        if matches!(
            block["type"].as_str(),
            Some("image" | "image_block" | "chart" | "table" | "code" | "equation")
        ) && block["bbox"].is_array()
        {
            let b = graphics::bbox(block);
            if (top..floor).contains(&b[1])
                && right.min(b[2]) - left.max(b[0]) >= 0.35 * (right - left)
            {
                limit = limit.min(b[1])
            }
        }
    }
    let mut lines = members
        .iter()
        .copied()
        .filter(|l| {
            l.angle == 0
                && (top..limit).contains(&cy(l.bbox))
                && !marginal(l)
                && l.semantic_type.as_deref() != Some("page_footnote")
        })
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return None;
    }
    let h = median(lines.iter().map(|l| em(l)).collect());
    let edge = lines.iter().map(|l| l.bbox[0]).min_by(f64::total_cmp)?;
    lines.sort_by(|a, b| {
        cy(a.bbox)
            .total_cmp(&cy(b.bbox))
            .then(a.bbox[0].total_cmp(&b.bbox[0]))
    });
    let mut rows = Vec::<Vec<&Item>>::new();
    for l in lines {
        if let Some(group) = rows.last_mut()
            && cy(l.bbox) - cy(group[0].bbox) <= 0.5 * h
        {
            group.push(l)
        } else {
            rows.push(vec![l])
        }
    }
    let mut texts = vec![];
    for group in &mut rows {
        group.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
        texts.push(
            group
                .iter()
                .map(|l| l.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .trim_matches(ucd::is_space)
                .to_owned(),
        )
    }
    let years = texts
        .iter()
        .enumerate()
        .filter(|(_, text)| {
            re!(r"(?:(?:^|[.,;])\s*(?:18|19|20)\d{2}[a-z]?\s*[.,;)]|\((?:18|19|20)\d{2}[a-z]?\))")
                .is_match(text)
        })
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    if let &[a, b, ..] = years.as_slice() {
        let first = &texts[0];
        let named = initial(first)
            || dated(first)
            || re!(r"^(?:and\s+)?[A-ZÀ-Þ][\p{L}\p{Nl}\p{No}]+\s+[A-ZÀ-Þ][\p{L}\p{Nl}\p{No}]+")
                .is_match(first);
        let link = re!(r"(?i)https?://|\bdoi\s*:|\barxiv\s*:").is_match(&texts[..=a].join(" "))
            && texts[a + 1..=b]
                .iter()
                .any(|s| number(s).is_some_and(|(_, _, rest)| initial(rest)));
        if (named || link)
            && (1..=a).all(|i| rows[i][0].bbox[1] - bottom_of(&rows[i - 1]) <= 2.5 * h)
        {
            return Some(limit);
        }
    }
    let mut previous = None;
    for (row, text) in rows.iter().zip(&texts) {
        let l = row[0];
        let indent = (l.bbox[0] - edge) / h;
        let linked = if let Some(v) = previous {
            indent > 0.45 && indent <= 4. && l.bbox[1] - v <= 1.6 * h
        } else {
            tail.is_some_and(|t| {
                (l.bbox[0] - t.bbox[0]).abs() <= 0.5 * h
                    && l.font_signature == t.font_signature
                    && (0.85 * h..=1.15 * h).contains(&em(t))
                    && text
                        .chars()
                        .next()
                        .is_some_and(|c| ucd::is_lower(c) || ucd::is_digit(c))
            })
        };
        if !initial(text) && !dated(text) && !linked {
            return previous;
        }
        previous = Some(bottom_of(row));
    }
    Some(limit)
}
