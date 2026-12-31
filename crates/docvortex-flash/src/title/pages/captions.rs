//! 题注续行与普通句尾需要保留正文身份。
use super::*;
/// 只在紧邻视觉框、字号和基线连续且末尾完整的图表题注中保护整组文字。
pub(crate) fn continuations(ls: &[Item], boxes: &[Box4]) -> BTreeSet<i64> {
    let mut out = BTreeSet::new();
    if boxes.is_empty() {
        return out;
    }
    let mut rows = BTreeMap::<usize, Vec<&Item>>::new();
    for l in ls {
        if l.angle == 0
            && let Some(id) = l.visual_row_id
        {
            rows.entry(id).or_default().push(l)
        }
    }
    for l in ls {
        if l.angle != 0
            || !l.caption_start
            || l.native_typographic_scale.unwrap_or(0.) == 0.
            || !re!(r"(?i)^(?:fig(?:ure)?\.?|table)\s*\d").is_match(&l.text)
        {
            continue;
        }
        let (Some(id), Some(mut base)) = (l.visual_row_id, l.baseline) else {
            continue;
        };
        let first = &rows[&id];
        let b = union(first.iter().map(|r| r.bbox)).unwrap();
        let em = b[3] - b[1];
        if em <= 0. {
            continue;
        }
        let beside = boxes
            .iter()
            .any(|v| (0.0..=2. * em).contains(&(b[0] - v[2])) && v[1] - em <= b[1] && b[1] < v[3]);
        let below = boxes.iter().any(|&v| {
            (-0.25 * em..=2. * em).contains(&(b[1] - v[3])) && (cx(b) - cx(v)).abs() <= em
        });
        if !beside && !below {
            continue;
        }
        let mut group = first.clone();
        let mut previous = *first
            .iter()
            .rev()
            .max_by(|a, b| a.bbox[2].total_cmp(&b.bbox[2]))
            .unwrap();
        let mut n = id + 1;
        while let Some([tail]) = rows.get(&n).map(Vec::as_slice) {
            let text = tail.text.trim_matches(ucd::is_space);
            let Some(y) = tail.baseline else { break };
            if tail.caption_start
                || tail.structural_title
                || tail.explicit_section_title
                || tail.semantic_type.is_some()
                || tail.native_typographic_scale != l.native_typographic_scale
                || !(0.6 * em..=1.65 * em).contains(&(y - base))
                || previous
                    .text
                    .trim_end_matches(ucd::is_space)
                    .ends_with(['.', '!', '?', ':', ';'])
                || !(text.chars().next().is_some_and(ucd::is_lower)
                    || re!(r"^\d+[.]$").is_match(text))
            {
                break;
            }
            if (tail.bbox[0] - b[0]).abs() > 0.55 * em
                && !(below && (cx(tail.bbox) - cx(b)).abs() <= em)
            {
                break;
            }
            group.push(tail);
            if text.chars().count() <= 70
                && width(tail.bbox) < 0.75 * width(b)
                && text.ends_with(['.', '!', '?'])
            {
                out.extend(group.iter().map(|x| x.source_index));
                break;
            }
            previous = tail;
            base = y;
            n += 1;
        }
    }
    out
}
/// 图像正下方的紧邻居中行优先留给题注归属。
pub(super) fn demote(ls: &mut [Item], rows: &[Slot], boxes: &[Box4]) {
    for r in rows {
        if heading(&ls[r.i])
            && boxes.iter().any(|&v| {
                (-0.25 * r.h..=1.5 * r.h).contains(&(r.b[1] - v[3]))
                    && geo::axis_overlap(r.b, v, 0, true) >= 0.35
                    && (cx(r.b) - cx(v)).abs() <= 0.35 * width(v).max(r.width())
            })
        {
            ls[r.i].semantic_type = None;
        }
    }
}
/// 紧跟长行的短句末如果字号相符就还原为正文，避免将末行标点误作单独题名。
pub(super) fn tails(ls: &mut [Item], rows: &[Slot]) {
    for r in rows {
        let l = &ls[r.i];
        if !heading(l) || !terminal(l) {
            continue;
        }
        let Some(a) = rows
            .iter()
            .rev()
            .filter(|a| {
                a.i != r.i
                    && ls[a.i].semantic_type.is_none()
                    && a.b[3] <= r.b[1]
                    && (a.b[0] - r.b[0]).abs() <= 0.75 * r.h
            })
            .max_by(|a, b| a.b[3].total_cmp(&b.b[3]))
        else {
            continue;
        };
        let (x, y) = ((a.b[3] - a.b[1]).max(0.1), (r.b[3] - r.b[1]).max(0.1));
        let compatible = family(l, &ls[a.i]) && (0.75..=1.25).contains(&(r.h / a.h.max(0.1)))
            || (0.8..=1.2).contains(&(y / x));
        if compatible
            && r.b[1] - a.b[3] <= 0.9 * r.h.max(a.h).max(x).max(y)
            && a.width() >= 1.5 * r.width()
            && !terminal(&ls[a.i])
        {
            ls[r.i].semantic_type = None
        }
    }
}
