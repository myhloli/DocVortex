//! 缺失字重的文档用多次出现的短标题与长正文之间的字体切换恢复结构。
use super::*;
/// 最多使用五条正文行，横向同排的片段先合并，宽行的中位左右边界构成正文参考框。
fn following(ls: &[Item], ids: &[usize], em: f64) -> Option<Box4> {
    let mut groups = Vec::<(usize, Box4)>::new();
    for &i in ids.iter().take(20) {
        let l = &ls[i];
        if l.semantic_type.is_some()
            || l.paragraph_group.is_some()
            || l.title_suppressed
            || groups
                .first()
                .is_some_and(|&(j, _)| ls[j].font_signature != l.font_signature)
        {
            break;
        }
        if let Some((j, b)) = groups.last_mut() {
            if (cy(l.bbox) - cy(ls[*j].bbox)).abs() < 0.2 * em {
                *b = geo::union_pair(*b, l.bbox);
                continue;
            }
            if l.bbox[1] - b[3] > 0.8 * em || groups.len() >= 5 {
                break;
            }
        }
        groups.push((i, l.bbox));
    }
    if groups.len() < 2 {
        return None;
    }
    let widest = groups.iter().map(|(_, b)| b[2] - b[0]).fold(0., f64::max);
    let wide = groups
        .iter()
        .map(|(_, b)| b)
        .filter(|b| b[2] - b[0] >= 0.8 * widest)
        .collect::<Vec<_>>();
    if wide.len() < 2 {
        return None;
    }
    Some([
        median(wide.iter().map(|b| b[0]).collect()),
        groups[0].1[1],
        median(wide.iter().map(|b| b[2]).collect()),
        groups.last()?.1[3],
    ])
}
/// 同一字体若能连续构成四行以上的正文，则不再用作缺失字重的标题证据。
pub(crate) fn unknown(pages: &mut [Prepared]) {
    let mut bodies = HashSet::new();
    let mut candidates = BTreeMap::<lines::Signature, Vec<(usize, Vec<usize>)>>::new();
    for (n, p) in pages.iter().enumerate().skip(1) {
        let h = p.size[1];
        let ls = &p.lines;
        let boxes = p.fixed.iter().map(graphics::bbox).collect::<Vec<_>>();
        let layout = layout::evidence(ls, p.size, 0, &boxes);
        for lane in &layout.lanes {
            let Some([left, right]) = layout.corridor([lane.left, 0., lane.right, 1.]) else {
                continue;
            };
            let ids = sorted(
                ls,
                ls.iter()
                    .enumerate()
                    .filter(|(_, l)| {
                        l.angle == 0
                            && (left..right).contains(&cx(l.bbox))
                            && l.bbox[1] >= 0.06 * h
                            && l.bbox[3] <= 0.93 * h
                            && matches!(l.semantic_type.as_deref(), None | Some("paragraph_title"))
                            && !l.enclosed(&boxes)
                    })
                    .map(|(i, _)| i),
            );
            if ids.len() < 4 {
                continue;
            }
            let em = median(ids.iter().map(|&i| ls[i].height(ls[i].bbox)).collect());
            let mut i = 0;
            while i < ids.len() {
                let first = &ls[ids[i]];
                let mut j = i + 1;
                while j < ids.len() {
                    let v = &ls[ids[j]];
                    if v.font_signature != first.font_signature
                        || (v.bbox[0] - first.bbox[0]).abs() > 0.5 * em
                            && (cx(v.bbox) - cx(first.bbox)).abs() > 0.5 * em
                        || !(-0.25 * em..=0.8 * em).contains(&(v.bbox[1] - ls[ids[j - 1]].bbox[3]))
                    {
                        break;
                    }
                    j += 1;
                }
                let group = &ids[i..j];
                let start = i;
                i = j;
                let Some(font) = &first.font_signature else {
                    continue;
                };
                if group.len() >= 4 {
                    bodies.insert(font.clone());
                    continue;
                }
                let Some(&k) = ids.get(j) else { continue };
                let next = &ls[k];
                if group.iter().any(|&i| {
                    ls[i].dominant_font_weight.is_some()
                        || ls[i].font_coverage < 0.75
                        || ls[i].paragraph_terminal
                }) || next.font_signature.as_ref() == Some(font)
                    || next.bbox[2] - next.bbox[0] < 0.25 * (right - left)
                    || re!(r"[A-Za-z]{2,}").find_iter(&next.text).take(4).count() < 4
                {
                    continue;
                }
                let count = group
                    .iter()
                    .flat_map(|&i| ls[i].text.split(ucd::is_space))
                    .filter(|s| !s.is_empty())
                    .count();
                let title = first.text.trim_matches(ucd::is_space);
                if !((2..=30).contains(&count)
                    || count == 1
                        && title.chars().all(ucd::is_alpha)
                        && (5..=25).contains(&title.chars().count()))
                {
                    continue;
                }
                if (next.bbox[0] - first.bbox[0]).abs() > em
                    && (cx(first.bbox) - (lane.left + lane.right) * 0.5).abs() > em
                    && following(ls, &ids[j..], em)
                        .is_none_or(|b| (cx(bounds(ls, group)) - cx(b)).abs() > 0.5 * em)
                {
                    continue;
                }
                if (-0.1 * em..=1.5 * em).contains(&(next.bbox[1] - ls[ids[j - 1]].bbox[3]))
                    && (start == 0 || first.bbox[1] - ls[ids[start - 1]].bbox[3] >= 0.3 * em)
                {
                    candidates
                        .entry(font.clone())
                        .or_default()
                        .push((n, group.to_vec()))
                }
            }
        }
    }
    for (font, groups) in candidates {
        if bodies.contains(&font) || groups.len() < 3 || groups[0].0 == groups.last().unwrap().0 {
            continue;
        }
        for (n, ids) in groups {
            for i in ids {
                let l = &mut pages[n].lines[i];
                l.semantic_type = Some("paragraph_title".into());
                l.structural_title = true
            }
        }
    }
}
/// 当小号粗体位于稳定正文栏的首行上方时，把对齐的最多三行合为同一标题带。
pub(crate) fn small(p: &mut Prepared, n: usize) {
    if n == 0 {
        return;
    }
    let boxes = p.fixed.iter().map(graphics::bbox).collect::<Vec<_>>();
    let layout = layout::evidence(&p.lines, p.size, 0, &boxes);
    let corridors = layout
        .lanes
        .iter()
        .filter_map(|lane| layout.corridor([lane.left, 0., lane.right, 1.]))
        .collect::<Vec<_>>();
    let ls = &mut p.lines;
    let mut processed = HashSet::new();
    for [left, right] in corridors {
        let ids = sorted(
            ls,
            (0..ls.len()).filter(|&i| ls[i].angle == 0 && (left..right).contains(&cx(ls[i].bbox))),
        );
        for (i, &idx) in ids.iter().enumerate() {
            let f = &ls[idx];
            let Some(fw) = f.dominant_font_weight else {
                continue;
            };
            if processed.contains(&f.source_index)
                || f.semantic_type.is_some()
                || f.title_suppressed
                || f.paragraph_group.is_some()
                || f.font_coverage < 0.9
                || f.caption_start
                || f.paragraph_terminal
            {
                continue;
            }
            let scale = f.height(f.bbox);
            let mut j = i + 1;
            while j < ids.len() && j - i < 3 {
                let l = &ls[ids[j]];
                if l.semantic_type.is_some()
                    || l.title_suppressed
                    || l.paragraph_group.is_some()
                    || l.font_signature != f.font_signature
                    || l.paragraph_terminal
                    || (l.bbox[0] - f.bbox[0]).abs() > 0.5 * scale
                    || !(-0.1 * scale..=0.8 * scale).contains(&(l.bbox[1] - ls[ids[j - 1]].bbox[3]))
                {
                    break;
                }
                j += 1;
            }
            let Some(&bi) = ids.get(j) else { continue };
            let body = &ls[bi];
            let em = body.height(body.bbox);
            let (Some(b), Some(bw)) = (following(ls, &ids[j..], em), body.dominant_font_weight)
            else {
                continue;
            };
            let group = &ids[i..j];
            let band = bounds(ls, group);
            let h = p.size[1];
            if body.font_coverage < 0.9
                || !(0.65..=0.85).contains(&(scale / em))
                || fw < (bw + 100.).max(1.15 * bw)
                || band[2] > b[2] + 0.5 * em
                || !(-0.5 * em..=1.5 * em).contains(&(band[0] - b[0]))
                || !(0.35 * em..=2.5 * em).contains(&(body.bbox[1] - band[3]))
                || !(0.07 * h < band[1] && band[1] < band[3] && band[3] < 0.93 * h)
                || inside(band, &boxes)
                || near(band, &boxes, em)
            {
                continue;
            }
            if let Some(prev) = ids[..i].iter().rev().map(|&k| &ls[k]).find(|l| {
                !matches!(
                    l.semantic_type.as_deref(),
                    Some("header" | "footer" | "page_number")
                )
            }) {
                if !(0.65 * em..=2.5 * em).contains(&(band[1] - prev.bbox[3])) {
                    continue;
                }
            } else {
                let top = ls
                    .iter()
                    .filter(|l| {
                        l.angle == 0
                            && l.semantic_type.is_none()
                            && l.paragraph_group.is_none()
                            && l.font_signature == body.font_signature
                            && (0.9..=1.1).contains(&(l.height(l.bbox) / em))
                            && l.bbox[2] - l.bbox[0] >= 0.6 * (b[2] - b[0])
                    })
                    .map(|l| l.bbox[1])
                    .fold(f64::INFINITY, f64::min);
                if !(-3.5 * em..=0.5 * em).contains(&(band[1] - top)) {
                    continue;
                }
            }
            let id = f.source_index;
            for &k in group {
                let l = &mut ls[k];
                l.semantic_type = Some("paragraph_title".into());
                l.structural_title = true;
                l.title_band_id = Some(id);
                processed.insert(l.source_index);
            }
        }
    }
}
