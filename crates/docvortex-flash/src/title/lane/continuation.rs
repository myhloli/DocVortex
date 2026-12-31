//! 满栏和中外文混排的正文保护，防止行首强调被提升为独立标题。
use super::*;
/// 在压缩前可以按字形直接比较，压缩后以冻结的中日韩字体与墨迹高度比较。
pub(crate) fn shared_han(a: &Item, b: &Item) -> bool {
    if b.text.chars().count() < 25 {
        return false;
    }
    if let (Some(x), Some(y)) = (&a.native_cjk_style, &b.native_cjk_style) {
        return x.0 == y.0
            && x.1 == y.1
            && x.2 == y.2
            && x.3 > 0.
            && (0.9..=1.1).contains(&(y.3 / x.3));
    }
    let han = |c: &&Char| {
        matches!(c.text.chars().next(), Some('\u{4e00}'..='\u{9fff}'))
            && c.text.chars().count() == 1
    };
    let first = a.chars.iter().filter(han).collect::<Vec<_>>();
    if first.len() < 3 {
        return false;
    }
    let height = |c: &Char| c.bbox[3] - c.bbox[1];
    let em = median(first.iter().map(|c| height(c)).collect());
    let other = profile::middle(
        b.chars
            .iter()
            .filter(han)
            .filter(|c| {
                first.iter().any(|f| {
                    c.font.name == f.font.name
                        && c.font.flags == f.font.flags
                        && c.font.weight == f.font.weight
                })
            })
            .map(height),
    );
    em > 0. && other.is_some_and(|h| (0.9..=1.1).contains(&(h / em)))
}
/// 前一视觉行即使被拆成多段，也要合并其对齐范围与可靠字体再决定是否为续文。
pub(super) fn continues(ls: &[Item], rows: &[Slot], n: usize, w: f64, p: &BodyStyle) -> bool {
    if n == 0 {
        return false;
    }
    let (a, b) = (rows[n - 1], rows[n]);
    let (x, y) = (&ls[a.i], &ls[b.i]);
    if x.semantic_type.is_some() {
        return false;
    }
    let before = if let Some(id) = x.visual_row_id {
        rows[..n]
            .iter()
            .copied()
            .filter(|r| ls[r.i].visual_row_id == Some(id))
            .collect()
    } else {
        vec![a]
    };
    let reliable = before
        .iter()
        .map(|r| &ls[r.i])
        .filter(|l| l.font_signature.is_some() && l.font_coverage >= 0.5);
    let mixed = shared_han(x, y);
    if y.font_signature.is_some()
        && reliable.clone().next().is_some()
        && !mixed
        && !reliable
            .into_iter()
            .any(|l| l.same_family(y) && !l.weight_conflict(y))
    {
        return false;
    }
    let rect = union(before.iter().map(|r| r.b)).unwrap();
    let h = median(before.iter().map(|r| r.h).collect());
    let pair = h.max(b.h);
    let gap = Slot {
        i: a.i,
        b: rect,
        h: x.height(rect),
    }
    .gap(b, ls);
    ((0.8..=1.25).contains(&(b.h / h)) || mixed)
        && rect[2] - rect[0] >= 0.75 * w
        && (b.b[0] - rect[0]).abs() <= 2. * pair
        && (-0.25 * pair..=p.regular_gap + pair).contains(&gap)
}
/// 相邻且同左端的常规字段不能仅因页面居中变成标题。
pub(super) fn field(ls: &[Item], rows: &[Slot], n: usize, w: f64, h: f64) -> bool {
    let r = rows[n];
    (0.85..=1.15).contains(&(r.h / h))
        && [n.wrapping_sub(1), n + 1]
            .iter()
            .filter_map(|&i| rows.get(i))
            .any(|&s| {
                ls[s.i].semantic_type.is_none()
                    && (0.85..=1.15).contains(&(s.h / h))
                    && s.width() >= 0.35 * w
                    && (s.b[0] - r.b[0]).abs() <= 0.75 * h
                    && s.gap(r, ls).max(r.gap(s, ls)) <= 1.5 * h
            })
}
/// 连续三个对齐的长英文句行、末尾有句点且整体不加粗时保留为正文。
pub(crate) fn sentences(ls: &[Item], rows: &[Slot], n: usize, w: f64, p: &BodyStyle) -> bool {
    let Some(run) = rows.get(n..n + 3) else {
        return false;
    };
    let first = &ls[run[0].i];
    if first.explicit_section_title || first.structural_title {
        return false;
    }
    let h = p.body_height;
    if !run.iter().all(|r| {
        let l = &ls[r.i];
        l.semantic_type.is_none()
            && (0.85..=1.15).contains(&(r.h / h))
            && r.width() >= 0.8 * w
            && (r.b[0] - run[0].b[0]).abs() <= 0.3 * h
            && first.title_compatible(l)
            && words(&l.text) >= 6
            && (l.font_signature.is_none() || !l.bold())
    }) {
        return false;
    }
    run[..2]
        .iter()
        .any(|r| ls[r.i].text.contains([',', ';', '(', ')']))
        && re!(r#"[.!?：:][\])’"']*$"#).is_match(ls[run[2].i].text.trim_end_matches(ucd::is_space))
        && run
            .windows(2)
            .all(|v| (-0.1 * h..=p.regular_gap + 0.3 * h).contains(&v[0].gap(v[1], ls)))
}
/// 编号引导语只有在两行均使用正文行距、且未延续为三行时，才接受双行证据。
pub(crate) fn two(ls: &[Item], rows: &[Slot], n: usize, w: f64, h: f64) -> bool {
    let Some(&tail) = rows.get(n + 1) else {
        return false;
    };
    let lead = rows[n];
    let (a, b) = (&ls[lead.i], &ls[tail.i]);
    if !a.two_line_run_in_candidate
        || [a, b]
            .iter()
            .any(|l| l.semantic_type.is_some() || l.structural_title || l.explicit_section_title)
        || a.native_typographic_scale.unwrap_or(0.) == 0.
        || a.native_typographic_scale != b.native_typographic_scale
    {
        return false;
    }
    let (Some(x), Some(y), Some(row)) = (a.baseline, b.baseline, a.visual_row_id) else {
        return false;
    };
    if b.source_index != a.source_index + 1
        || b.visual_row_id != Some(row + 1)
        || (tail.b[0] - lead.b[0]).abs() > 0.3 * h
        || lead.width() < 0.9 * w
    {
        return false;
    }
    let pitch = y - x;
    if let Some(third) = rows.get(n + 2) {
        let t = &ls[third.i];
        if t.source_index == b.source_index + 1
            && t.native_typographic_scale == a.native_typographic_scale
            && (third.b[0] - lead.b[0]).abs() <= 0.3 * h
            && t.baseline
                .is_some_and(|z| (z - y - pitch).abs() <= 0.1 * pitch)
        {
            return false;
        }
    }
    let steps = rows
        .windows(2)
        .filter_map(|pair| {
            let (s, t) = (pair[0], pair[1]);
            if [s.i, t.i].iter().any(|&k| k == lead.i || k == tail.i) {
                return None;
            }
            let (u, v) = (&ls[s.i], &ls[t.i]);
            let delta = v.baseline? - u.baseline?;
            (v.visual_row_id == Some(u.visual_row_id? + 1)
                && u.semantic_type.is_none()
                && v.semantic_type.is_none()
                && (s.b[0] - t.b[0]).abs() <= 1.5 * h
                && u.native_typographic_scale == v.native_typographic_scale
                && u.native_typographic_scale == a.native_typographic_scale
                && s.width().min(t.width()) > 0.4 * w
                && 1.1 * h < delta
                && delta < 2.4 * h)
                .then_some(delta)
        })
        .collect::<Vec<_>>();
    if steps.len() < 3 {
        return false;
    }
    let base = median(steps);
    (pitch - base).abs() <= 0.1 * base
}
/// 识别与正文连排的编号小标题，同时保留后续组段需要的起点标志。
pub(super) fn inline(ls: &mut [Item], rows: &[Slot], n: usize, w: f64, p: &BodyStyle) -> bool {
    let h = p.body_height;
    let r = rows[n];
    if two(ls, rows, n, w, h) {
        ls[r.i].numbered_run_in_start = true;
        ls[rows[n + 1].i].title_suppressed = true;
        return true;
    }
    for j in n.saturating_sub(1)..=n {
        let Some(run) = rows.get(j..j + 3) else {
            continue;
        };
        let first = &ls[run[0].i];
        if !first.numbered_run_in_lead
            || run[2].h > 1.15 * h
            || first.native_typographic_scale.unwrap_or(0.) == 0.
        {
            continue;
        }
        if run.iter().any(|s| {
            let l = &ls[s.i];
            l.semantic_type.is_some()
                || l.structural_title
                || l.explicit_section_title
                || l.native_typographic_scale != first.native_typographic_scale
                || !(0.85..=1.25).contains(&(s.h / h))
                || s.width() < 0.9 * w
                || (s.b[0] - run[0].b[0]).abs() > 0.3 * h
        }) {
            continue;
        }
        let (x, y) = (run[1].b[1] - run[0].b[1], run[2].b[1] - run[1].b[1]);
        if x.min(y) > 0. && x.max(y) <= (1.06 * x.min(y)).min(2.1 * h) {
            ls[run[0].i].numbered_run_in_start = true;
            return true;
        }
    }
    let Some(&next) = rows.get(n + 1) else {
        return false;
    };
    if !(0.85..=1.15).contains(&(r.h / h)) || r.width() < 0.9 * w {
        return false;
    }
    let l = &ls[next.i];
    l.semantic_type.is_none()
        && (p.body_font.is_none()
            || l.font_signature.is_none()
            || l.font_coverage < 0.75
            || shared(&l.font_signature, &p.body_font))
        && (0.75..=1.15).contains(&(next.h / h))
        && next.width() >= 0.75 * w
        && r.gap(next, ls) <= p.regular_gap + 0.25 * h
}
