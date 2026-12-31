//! 首页与双语第二题名。首先锁定最可靠的主标题，再恢复同栏和跨栏的折行。
use super::*;
use unicode_normalization::UnicodeNormalization;

/// 当摘要、关键词、居中长标题及独立作者行同时存在时恢复第二语言题名。
fn second(ls: &mut [Item], [w, h]: Size) {
    if !ls
        .iter()
        .any(|l| re!(r"(?i)^\s*(?:abstract|摘要)\s*[:：]").is_match(&l.text))
        || !ls
            .iter()
            .any(|l| re!(r"(?i)^\s*(?:key\s*words?|关键词)\s*[:：]").is_match(&l.text))
    {
        return;
    }
    let mut ids = ls
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.angle == 0
                && l.semantic_type.is_none()
                && !l.title_suppressed
                && (0.075 * h..=0.18 * h).contains(&l.bbox[1])
                && (cx(l.bbox) - 0.5 * w).abs() <= 0.04 * w
                && re!(r"[A-Za-z]{3,}").is_match(&l.text)
        })
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    if !(2..=4).contains(&ids.len()) || !ids.iter().any(|&i| width(ls[i].bbox) >= 0.65 * w) {
        return;
    }
    ids.sort_by(|&i, &j| ls[i].bbox[1].total_cmp(&ls[j].bbox[1]));
    let last = &ls[*ids.last().unwrap()];
    let bottom = last.bbox[3];
    let em = last.height(last.bbox);
    if ls
        .iter()
        .filter(|l| {
            l.bbox[1] > bottom
                && l.bbox[1] < bottom + 6. * em
                && re!(r"\b[A-Z]{2,}\s+[A-Z][a-z]+").is_match(&l.text)
        })
        .map(|l| l.bbox[1])
        .min_by(f64::total_cmp)
        .is_none_or(|y| y - bottom < em)
    {
        return;
    }
    let id = ids.iter().map(|&i| ls[i].source_index).min().unwrap();
    for i in ids {
        let l = &mut ls[i];
        l.semantic_type = Some("doc_title".into());
        l.title_band_id = Some(id);
        l.structural_title = true;
    }
}
/// 用摘要上边界和长英文作者行保护带机构编号的元信息。
pub(super) fn secondary(ls: &mut [Item], size: Size) {
    second(ls, size);
    let tops = ls
        .iter()
        .filter(|l| {
            re!(r"(?i)^\s*(?:abstract|摘要)\s*[:：]").is_match(&l.text.nfkc().collect::<String>())
        })
        .map(|l| l.bbox[1])
        .collect::<Vec<_>>();
    if tops.is_empty() {
        return;
    }
    for i in 0..ls.len() {
        let l = &ls[i];
        if l.semantic_type.is_none()
            && re!(r"^\s*\d{1,2}[A-Z][a-z]").is_match(&l.text.nfkc().collect::<String>())
            && tops
                .iter()
                .any(|&t| l.bbox[3] < t && t <= l.bbox[3] + 12. * l.height(l.bbox))
            && ls.iter().any(|peer| {
                peer.bbox[3] < l.bbox[1]
                    && l.bbox[1] - peer.bbox[3] <= 8. * peer.height(peer.bbox)
                    && width(peer.bbox) >= 0.6 * size[0]
                    && peer.text.nfkc().filter(char::is_ascii_alphabetic).count() >= 20
            })
        {
            ls[i].semantic_type = Some("text".into());
            ls[i].title_suppressed = true
        }
    }
}
/// 文档主标题允许字体覆盖率较低时的微小字族变化，明显加粗差异依然阻断。
fn fonts(a: &Item, b: &Item) -> bool {
    a.title_compatible(b) || a.font_coverage.min(b.font_coverage) < 0.85 && !a.weight_conflict(b)
}
/// 首屏较高、靠上、居中的长行具有更高优先级；遇到字形膨胀时提高纵向位置权重。
fn seed(
    ls: &[Item],
    lanes: &mut [Lane],
    [w, h]: Size,
    body: Option<&Body>,
) -> Result<Option<(usize, usize)>> {
    let mut all = vec![];
    for lane in &mut *lanes {
        all.push(lane.profile(ls)?.body_height)
    }
    let em = body
        .map(|b| b.body_height)
        .or_else(|| {
            profile::middle(
                lanes
                    .iter()
                    .zip(&all)
                    .filter_map(|(l, &x)| (!l.span).then_some(x)),
            )
        })
        .unwrap_or_else(|| all.iter().copied().min_by(f64::total_cmp).unwrap_or(1.));
    let mut best = None;
    let mut high = f64::NEG_INFINITY;
    for (n, lane) in lanes.iter().enumerate() {
        let items = lane
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| ls[r.i].semantic_type.is_none())
            .collect::<Vec<_>>();
        for (k, &(i, r)) in items.iter().enumerate() {
            let ratio = r.h / all[n].min(1.25 * em).max(0.1);
            let base = r.h / em.max(0.1);
            let wr = r.width() / lane.width();
            let centered = (cx(r.b) - (lane.left + lane.right) * 0.5).abs() <= 0.15 * lane.width();
            let page = (cx(r.b) - 0.5 * w).abs() <= 0.15 * w;
            let full = r.width() / w.max(0.1);
            let span = lane.span && centered && wr >= 0.65 && base >= 1.3;
            let isolated = page
                && full >= 0.5
                && base >= 1.12
                && cy(r.b) < 0.25 * h
                && !items.iter().any(|(_, s)| {
                    ls[s.i].font_signature == ls[r.i].font_signature && s.b[1] > r.b[1]
                })
                && items
                    .iter()
                    .all(|(_, s)| s.i == r.i || (s.b[1] - r.b[1]).abs() > 1.5 * r.h);
            if cy(r.b) > 0.45 * h
                || ratio < 1.4 && !span && !isolated
                || wr < 0.2
                || !centered && ratio < 1.7
                || !page && full < 0.45 && ratio < 1.8
            {
                continue;
            }
            let weight = if body.is_some_and(|b| b.has_style_scale_repairs) {
                4.
            } else {
                1.
            };
            let score = ratio
                + if centered { 0.75 } else { 0. }
                + if page { 1.25 } else { 0. }
                + if full >= 0.55 { 0.75 } else { 0. }
                + weight * (0.45 - cy(r.b) / h).max(0.)
                - 0.02 * k as f64;
            if score > high {
                best = Some((n, i));
                high = score
            }
        }
    }
    Ok(best)
}
/// 从胜出的题名行向上、下吸收相邻且同风格的标题。
fn select(ls: &mut [Item], lane: &Lane, n: usize) {
    let a = lane.rows[n];
    ls[a.i].semantic_type = Some("doc_title".into());
    for step in [-1isize, 1] {
        let (mut j, mut prev) = (n, a.b);
        while let Some(i) = j.checked_add_signed(step).filter(|&v| v < lane.rows.len()) {
            let r = lane.rows[i];
            if ls[r.i].semantic_type.is_some()
                || r.b[1] > a.b[3]
                    && ls[r.i].font_signature == ls[a.i].font_signature
                    && r.h < 0.9 * a.h
                || !(0.8..=1.25).contains(&(r.h / a.h))
                || !fonts(&ls[a.i], &ls[r.i])
            {
                break;
            }
            if gap(r.b, prev) > 1.1 * a.h
                || (cx(r.b) - cx(a.b)).abs() > 0.18 * lane.width()
                    && (r.b[0] - a.b[0]).abs() > 0.75 * a.h
            {
                break;
            }
            ls[r.i].semantic_type = Some("doc_title".into());
            prev = r.b;
            j = i;
        }
    }
}
/// 错分到邻栏的题名续行每次只补入最近的一行，并立即重算组合边界。
fn across(ls: &mut [Item], rows: &[Slot], [w, h]: Size) -> Option<f64> {
    let mut items = rows
        .iter()
        .filter(|r| ls[r.i].semantic_type.as_deref() == Some("doc_title"))
        .collect::<Vec<_>>();
    loop {
        let b = union(items.iter().map(|r| r.b))?;
        let em = median(items.iter().map(|r| r.h).collect());
        let distance = |r: &&Slot| (r.b[1] - b[3]).abs().min((b[1] - r.b[3]).abs());
        let selected = rows
            .iter()
            .filter(|r| ls[r.i].semantic_type.is_none() && cy(r.b) <= 0.45 * h)
            .filter(|r| {
                if r.b[1] > b[3]
                    && r.h < 0.9 * em
                    && items
                        .iter()
                        .any(|a| ls[r.i].font_signature == ls[a.i].font_signature)
                {
                    return false;
                }
                if !(0.8..=1.25).contains(&(r.h / em.max(0.1)))
                    || !items.iter().any(|a| fonts(&ls[a.i], &ls[r.i]))
                {
                    return false;
                }
                let tw = width(b).max(0.1);
                gap(r.b, b) <= 1.1 * em
                    && ((r.b[0] - b[0]).abs() <= 0.75 * em && r.width() >= 0.25 * tw
                        || (cx(r.b) - cx(b)).abs() <= 0.18 * w && r.width() >= 0.45 * tw)
            })
            .min_by(|a, b| distance(a).total_cmp(&distance(b)));
        let Some(r) = selected else { return Some(b[3]) };
        ls[r.i].semantic_type = Some("doc_title".into());
        items.push(r)
    }
}
/// 经尺度校准后只补认后接较短居中行的第二条居中题名带。
pub(super) fn document(
    ls: &mut [Item],
    rows: &[Slot],
    lanes: &mut [Lane],
    size: Size,
    body: Option<&Body>,
) -> Result<Option<f64>> {
    if let Some((n, i)) = seed(ls, lanes, size, body)? {
        select(ls, &lanes[n], i)
    }
    let bottom = across(ls, rows, size);
    let (Some(y), Some(d)) = (bottom, body.filter(|d| d.has_style_scale_repairs)) else {
        return Ok(bottom);
    };
    let [w, h] = size;
    let em = d.body_height.max(0.1);
    let mut ordered = rows.to_vec();
    ordered.sort_by(|a, b| a.row(ls).cmp(&b.row(ls)));
    let mut end = y;
    for (i, r) in ordered.iter().enumerate() {
        let c = cy(r.b);
        if ls[r.i].semantic_type.is_some()
            || !(y + 4. * em..=0.58 * h).contains(&c)
            || !(0.4..=0.8).contains(&(r.width() / w.max(0.1)))
            || (cx(r.b) - w * 0.5).abs() > 0.08 * w
            || ls[r.i].regular(body)
        {
            continue;
        }
        if let Some(next) = ordered[i + 1..]
            .iter()
            .find(|s| ls[s.i].semantic_type.is_none() && cy(s.b) > c)
            && (cx(next.b) - 0.5 * w).abs() <= 0.12 * w
            && next.width() / w.max(0.1) <= 0.45
            && (next.b[1] - r.b[3]).max(0.) <= 2. * em
        {
            ls[r.i].semantic_type = Some("doc_title".into());
            end = end.max(r.b[3]);
        }
    }
    Ok(Some(end))
}
/// 只有借助整页尺度才达到主标题阈值的行需要保留前置信息保护。
pub(super) fn fallback(ls: &[Item], lanes: &mut [Lane], body: Option<&Body>) -> Result<bool> {
    let mut cols = vec![];
    for l in lanes.iter_mut().filter(|l| !l.span) {
        cols.push(l.profile(ls)?.body_height)
    }
    if cols.is_empty() {
        return Ok(false);
    }
    let em = body
        .map_or_else(|| median(cols), |b| b.body_height)
        .max(0.1);
    Ok(lanes.iter().flat_map(|l| &l.rows).any(|r| {
        ls[r.i].semantic_type.as_deref() == Some("doc_title") && (1.3..1.4).contains(&(r.h / em))
    }))
}
