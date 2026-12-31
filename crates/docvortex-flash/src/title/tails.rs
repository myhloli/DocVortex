//! 挂起编号、图片挤开的正文和短中文跨行句需要保留各自的来源顺序。
use super::*;
use page::compact::{freeze, label};
/// 计算任意语言空白分词后的非空词数。
pub(super) fn count(s: &str) -> usize {
    s.split(ucd::is_space).filter(|v| !v.is_empty()).count()
}
/// 短纯中文标题需要后续两行正文支持，排除紧贴上一行的句尾。
pub(crate) fn short(ls: &mut [Item]) {
    let ids = sorted(ls, 0..ls.len());
    for &i in &ids {
        let l = &ls[i];
        if l.semantic_type.is_some()
            || l.paragraph_group.is_some()
            || l.caption_start
            || l.formula_candidate_only
            || l.angle != 0
            || l.font_signature.is_none()
            || !re!(r"^[㐀-鿿]{4,16}$").is_match(l.text.trim_matches(ucd::is_space))
        {
            continue;
        }
        let b = l.bbox;
        let mut followers = ids
            .iter()
            .copied()
            .filter(|&j| j != i)
            .map(|j| &ls[j])
            .filter(|s| {
                s.semantic_type.is_none()
                    && s.paragraph_group.is_none()
                    && !s.caption_start
                    && s.angle == 0
                    && (s.bbox[0] - b[0]).abs() <= 0.3 * l.effective_height
                    && s.bbox[1] >= b[3]
            });
        let (Some(first), Some(second)) = (followers.next(), followers.next()) else {
            continue;
        };
        let h = first.effective_height.max(second.effective_height);
        let w = first.bbox[2] - first.bbox[0];
        if h <= 0.
            || w < 12. * h
            || b[2] - b[0] >= 0.5 * w
            || !(1.0..=1.65).contains(&(l.effective_height / h))
            || 0.9 * h > first.effective_height.min(second.effective_height)
            || !l.title_compatible(first)
            || !first.title_compatible(second)
            || !(0.0..=1.1 * h).contains(&(first.bbox[1] - b[3]))
            || !(-0.1 * h..=0.65 * h).contains(&(second.bbox[1] - first.bbox[3]))
            || han(&first.text) < 12
            || han(&first.text) + han(&second.text) < 18
                && !re!(r"》\s*[—–-]+\s*\d{4}[-./]\d{1,2}[-./]\d{1,2}\s*$").is_match(&second.text)
        {
            continue;
        }
        if !ls.iter().enumerate().any(|(j, s)| {
            j != i
                && s.angle == 0
                && !matches!(
                    s.semantic_type.as_deref(),
                    Some("paragraph_title" | "doc_title")
                )
                && s.bbox[3] <= b[1]
                && geo::axis_overlap(s.bbox, b, 0, true) >= 0.5
                && (0.0..1.2 * h).contains(&(b[1] - s.bbox[3]))
        }) {
            ls[i].semantic_type = Some("paragraph_title".into())
        }
    }
}
/// 对含分句标记的中文长句要求有真正衔接的上下文，撤销被错分的标题。
pub(crate) fn sentences(ls: &mut [Item]) {
    let comma = |s: &str| s.contains(['，', ',', '、', '；', ';']);
    for i in 0..ls.len() {
        let l = &ls[i];
        let h = l.effective_height.max(1.);
        let b = l.bbox;
        if !matches!(
            l.semantic_type.as_deref(),
            Some("paragraph_title" | "doc_title")
        ) || l.angle != 0
            || l.structural_title
            || l.explicit_section_title
            || l.caption_start
            || han(&l.text) < 6
            || !comma(&l.text)
            || l.text
                .trim_end_matches(ucd::is_space)
                .ends_with(['。', '！', '？', ':', '：'])
        {
            continue;
        }
        let Some(next) = ls
            .iter()
            .filter(|s| {
                s.angle == 0
                    && matches!(s.semantic_type.as_deref(), None | Some("text"))
                    && (-0.25 * h..=0.85 * h).contains(&(s.bbox[1] - b[3]))
                    && (-3. * h..=0.5 * h).contains(&(s.bbox[0] - b[0]))
                    && han(&s.text) > 0
            })
            .min_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]))
        else {
            continue;
        };
        if next.bbox[2] - next.bbox[0] >= 0.8 * (b[2] - b[0])
            && !ls.iter().any(|s| {
                s.angle == 0
                    && s.semantic_type.is_none()
                    && !s.structural_title
                    && (0.0..=h).contains(&(b[1] - s.bbox[3]))
                    && (s.bbox[0] - b[0]).abs() <= 0.5 * h
                    && s.bbox[2] - s.bbox[0] >= 0.85 * (b[2] - b[0])
                    && comma(&s.text)
                    && !s
                        .text
                        .trim_end_matches(ucd::is_space)
                        .ends_with(['。', '！', '？'])
            })
        {
            continue;
        }
        let l = &mut ls[i];
        l.title_suppressed = true;
        l.semantic_type = None;
        l.title_band_id = None;
        l.paragraph_group = None
    }
}
/// 悬挂标签左缘必须源自编号后第一个字形，遇到不同标签或样式立即停止续接。
pub(crate) fn hanging(ls: &mut [Item]) {
    for i in 0..ls.len() {
        let l = &ls[i];
        if l.angle != 0
            || l.semantic_type.as_deref() != Some("paragraph_title")
            || l.paragraph_group.is_some()
            || !l.numbered_heading_start
        {
            continue;
        }
        let x = label(l);
        let h = l.height(l.bbox);
        if x - l.bbox[0] < h || l.font_signature.is_none() || l.font_coverage < 0.9 {
            continue;
        }
        let mut members = vec![i];
        let mut after = (0..ls.len())
            .filter(|&j| {
                ls[j].bbox[1] > l.bbox[1] && ls[j].bbox[0] < l.bbox[2] && ls[j].bbox[2] > x
            })
            .collect::<Vec<_>>();
        after.sort_by(|&a, &b| ls[a].bbox[1].total_cmp(&ls[b].bbox[1]));
        for j in after {
            let s = &ls[j];
            let prev = ls[*members.last().unwrap()].bbox;
            if s.angle != 0
                || s.semantic_type.is_some()
                || s.paragraph_group.is_some()
                || s.caption_start
                || s.title_suppressed
                || s.numbered_heading_start
                || s.font_signature != l.font_signature
                || s.font_coverage < 0.9
                || s.bbox[2] > prev[2] + h
                || (s.bbox[0] - x).abs() > 0.3 * h
                || (s.height(s.bbox) - h).abs() > 0.1 * h
                || !(-0.15 * h..=0.55 * h).contains(&(s.bbox[1] - prev[3]))
            {
                break;
            }
            members.push(j)
        }
        if members.len() > 1 {
            band(ls, &members)
        }
    }
}
/// 仅在唯一匹配的粗体前行存在时拆出跨行题尾，后续正文保留原来源编号和冻结过的样式。
pub(crate) fn wrapped(ls: &mut Vec<Item>, size: Size) -> Result<()> {
    let mut next = page::resplit::following(ls);
    let n = ls.len();
    for i in 0..n {
        let l = &mut ls[i];
        if l.angle != 0 || l.semantic_type.is_some() || l.caption_start {
            continue;
        }
        if l.wrapped_title_parts.is_none() && !l.chars.is_empty() {
            freeze(l, size)?
        }
        let Some(parts) = l.wrapped_title_parts.as_ref() else {
            continue;
        };
        let b = parts[0].bbox;
        let sig = parts[0].font_signature.clone();
        let h = l.height(l.bbox);
        let mut prev = (0..n).filter(|&j| {
            let s = &ls[j];
            s.semantic_type.as_deref() == Some("paragraph_title")
                && s.angle == 0
                && s.dominant_font_weight.unwrap_or(0.) >= 600.
                && !s.paragraph_terminal
                && !s
                    .text
                    .trim_matches(ucd::is_space)
                    .ends_with(['.', '!', '?', '。', '！', '？'])
                && (label(s) - b[0]).abs() <= 0.5 * h
                && (-0.1 * h..=0.65 * h).contains(&(b[1] - s.bbox[3]))
                && s.font_signature.is_some()
                && s.font_signature == sig
        });
        let (Some(head), None) = (prev.next(), prev.next()) else {
            continue;
        };
        let [mut suffix, body] = *ls[i].wrapped_title_parts.take().unwrap();
        suffix.source_index = next;
        next += 1;
        let mut members = vec![head];
        let a = ls[head].bbox;
        members.extend((0..n).filter(|&j| {
            j != head
                && ls[j].semantic_type.as_deref() == Some("paragraph_title")
                && ls[j].font_signature == sig
                && geo::axis_overlap(ls[j].bbox, a, 1, true) >= 0.7
                && (0.0..=3. * h).contains(&(a[0] - ls[j].bbox[2]))
        }));
        let group = new_group(ls);
        let id = members.iter().map(|&j| ls[j].source_index).min().unwrap();
        for &j in &members {
            ls[j].section(id);
            ls[j].paragraph_group = Some(group)
        }
        suffix.section(id);
        suffix.paragraph_group = Some(group);
        let l = &mut ls[i];
        l.text = body.text;
        l.bbox = body.bbox;
        l.source_bbox = body.source_bbox;
        l.ink_bbox = None;
        l.chars.clear();
        l.font_signature = body.font_signature;
        l.dominant_font_weight = body.dominant_font_weight;
        l.median_glyph_width = body.median_glyph_width;
        l.leading_emphasis_width = None;
        let group = new_group(ls);
        ls[i].paragraph_group = Some(group);
        let mut after = (0..n)
            .filter(|&j| ls[j].source_index > ls[i].source_index)
            .collect::<Vec<_>>();
        after.sort_by_key(|&j| ls[j].source_index);
        let mut last = ls[i].bbox;
        for j in after {
            let s = &ls[j];
            if s.semantic_type.is_some()
                || s.caption_start
                || s.angle != 0
                || s.font_signature != ls[i].font_signature
                || !(0.9..=1.1).contains(&(s.height(s.bbox) / h))
                || !(-0.1 * h..=0.65 * h).contains(&(s.bbox[1] - last[3]))
                || (s.bbox[0] - b[0]).abs() > 0.5 * h
            {
                break;
            }
            last = s.bbox;
            ls[j].paragraph_group = Some(group)
        }
        ls.push(suffix);
    }
    Ok(())
}
/// 图片独占正文两行与短句尾之间的空白时，恢复同段归属并检查上一行的章节身份。
pub(crate) fn displaced(ls: &mut [Item], boxes: &[Box4]) {
    if boxes.is_empty() {
        return;
    }
    let mut ids = (0..ls.len()).collect::<Vec<_>>();
    ids.sort_by_key(|&i| ls[i].source_index);
    for (n, group) in ids.windows(3).enumerate() {
        if group.iter().any(|&i| {
            let l = &ls[i];
            l.angle != 0
                || l.semantic_type.is_some()
                || l.paragraph_group.is_some()
                || l.caption_start
                || l.formula_candidate_only
        }) {
            continue;
        }
        let (a, b, c) = (&ls[group[0]], &ls[group[1]], &ls[group[2]]);
        let h = a.height(a.bbox);
        let terminal = |l: &Item| {
            l.text
                .trim_end_matches(ucd::is_space)
                .ends_with(['.', '!', '?', ';', ':', '。', '！', '？', '；', '：'])
        };
        if a.font_signature.is_none()
            || [b, c].iter().any(|s| {
                s.font_signature != a.font_signature
                    || !(0.9..=1.1).contains(&(s.height(s.bbox) / h))
            })
            || count(&a.text) < 8
            || count(&b.text) < 8
            || b.paragraph_terminal
            || terminal(b)
            || !re!(r"^[a-z][A-Za-z-]*(?:\s+[a-z][A-Za-z-]*){0,2}[.!?]$")
                .is_match(c.text.trim_matches(ucd::is_space))
            || !(-0.1 * h..=0.6 * h).contains(&(b.bbox[1] - a.bbox[3]))
            || (a.bbox[0] - b.bbox[0]).abs() > 0.25 * h
            || (a.bbox[0] - c.bbox[0]).abs() > 0.25 * h
            || c.bbox[2] - c.bbox[0] > 5. * h
        {
            continue;
        }
        if boxes
            .iter()
            .filter(|&&v| {
                v[3] - v[1] >= 8. * h
                    && (b.bbox[3] - 0.2 * h..=b.bbox[3] + 2. * h).contains(&v[1])
                    && (c.bbox[1] - h..=c.bbox[3] + h).contains(&v[3])
                    && geo::axis_overlap(v, a.bbox, 0, true) >= 0.5
                    && geo::axis_overlap(v, c.bbox, 0, true) <= 0.1
            })
            .count()
            != 1
        {
            continue;
        }
        let heading = n.checked_sub(1).map(|i| ids[i]).filter(|&i| {
            let l = &ls[i];
            l.angle == 0
                && l.semantic_type.is_none()
                && l.font_signature == a.font_signature
                && (2..=6).contains(&count(&l.text))
                && !terminal(l)
                && (l.bbox[0] - a.bbox[0]).abs() <= 0.25 * h
                && (h..=3. * h).contains(&(a.bbox[1] - l.bbox[3]))
        });
        let g = new_group(ls);
        for &i in group {
            ls[i].paragraph_group = Some(g)
        }
        if let Some(i) = heading {
            band(ls, &[i])
        }
    }
}
