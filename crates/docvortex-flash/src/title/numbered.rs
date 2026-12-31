//! 分别识别普通编号、附录字母与大字号罗马数字标题，避免误认物理量或连续正文。
use super::*;

/// 返回可用的水平正文与既有标题，罗马序号判断还接受文档题名。
fn available(lines: &[Item], document: bool) -> Vec<usize> {
    lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.angle == 0
                && (matches!(l.semantic_type.as_deref(), None | Some("paragraph_title"))
                    || document && l.semantic_type.as_deref() == Some("doc_title"))
        })
        .map(|(i, _)| i)
        .collect()
}
/// 紧挨等号或关系符号的短数量表达式仍作为公式操作数。
fn quantity(text: &str, b: Box4, h: f64, lines: &[Item], ids: &[usize]) -> bool {
    re!(r"^\d+(?:[.,]\d+)?\s+[A-Za-zµμΩ°]{1,3}(?:[−–-]?\d+)?$").is_match(text)
        && ids.iter().any(|&i| {
            let l = &lines[i];
            matches!(
                l.text.trim_matches(ucd::is_space),
                "=" | "≈" | "≃" | "≅" | "≠" | "≤" | "≥" | "<" | ">"
            ) && (0.0..=0.65 * h).contains(&(b[0] - l.bbox[2]))
                && geo::axis_overlap(b, l.bbox, 1, true) >= 0.8
        })
}
/// 另一条同级编号长句与同字体悬挂续行同时存在时，按列表正文保留。
fn prose(i: usize, j: usize, text: &str, b: Box4, h: f64, lines: &[Item], ids: &[usize]) -> bool {
    let Some(marker) = re!(r"^(\d+(?:\.\d+)*)\.?\s+").captures(text) else {
        return false;
    };
    let body = &lines[j];
    if text.split_whitespace().count() < 8 || body.font_signature.is_none() {
        return false;
    }
    let (prefix, n) = counter(&marker[1]);
    if !ids.iter().any(|&k| {
        let l = &lines[k];
        if k == i
            || (l.bbox[0] - b[0]).abs() > 0.4 * h
            || l.font_signature != body.font_signature
            || l.text.split_whitespace().count() < 7
            || !l
                .text
                .trim_end_matches(ucd::is_space)
                .ends_with(['.', '!', '?', ';', ':', ','])
        {
            return false;
        }
        let Some(m) = re!(r"^\s*(\d+(?:\.\d+)*)\.?\s+").captures(&l.text) else {
            return false;
        };
        let (head, num) = counter(&m[1]);
        prefix == head && (&num + 1u8 == n || &n + 1u8 == num)
    }) {
        return false;
    }
    ids.iter().any(|&k| {
        let l = &lines[k];
        let r = l.bbox;
        k != i
            && k != j
            && l.semantic_type.is_none()
            && l.font_signature == body.font_signature
            && l.font_coverage >= 0.75
            && (0.85 * h..=1.15 * h).contains(&l.height(r))
            && (0.6 * h..=3.5 * h).contains(&(r[0] - b[0]))
            && (-0.15 * h..=0.42 * h).contains(&(r[1] - b[3]))
            && geo::center(r)[1] > geo::center(b)[1] + 0.5 * h
            && r[2] <= b[2] + 0.25 * h
            && re!(r"^[a-z][A-Za-z]+\s+\S+").is_match(l.text.trim_matches(ucd::is_space))
    })
}
/// 用编号和粗体共同确认标题，允许孤立编号和一个续行成为同一标题带。
pub(crate) fn classify(
    lines: &mut [Item],
    size: Size,
    containers: &[Box4],
    appendix: bool,
    protect: bool,
) {
    let ids = available(lines, false);
    for &i in &ids {
        let l = &lines[i];
        if protect && l.title_suppressed || l.title_band_id.is_some() && l.structural_title {
            continue;
        }
        let t = l.text.trim_matches(ucd::is_space);
        if appendix && !re!(r"^[A-Z](?:\s|$)").is_match(t)
            || !re!(r"^(?:\d+(?:\.\d+)*\.?|[A-Z])(?:\s|$|[-–—]\s*[A-Z])").is_match(t)
        {
            continue;
        }
        let h = l.height(l.bbox);
        let mut members = vec![i];
        if re!(r"^(?:\d+(?:\.\d+)*\.?|[A-Z])$").is_match(t) {
            let Some(j) = ids
                .iter()
                .copied()
                .filter(|&j| {
                    let o = &lines[j];
                    j != i
                        && (!protect || !o.title_suppressed)
                        && (0.0..=2. * h).contains(&(o.bbox[0] - l.bbox[2]))
                        && geo::axis_overlap(o.bbox, l.bbox, 1, true) >= 0.6
                })
                .min_by(|&a, &b| lines[a].bbox[0].total_cmp(&lines[b].bbox[0]))
            else {
                continue;
            };
            members.push(j)
        }
        let j = *members.last().unwrap();
        let body = &lines[j];
        let label = members
            .iter()
            .map(|&k| lines[k].text.trim_matches(ucd::is_space))
            .collect::<Vec<_>>()
            .join(" ");
        let b = union(members.iter().map(|&k| lines[k].bbox)).unwrap();
        let n = label.split_whitespace().count();
        if !body.bold()
            || body.font_coverage < 0.75
            || n > 15
            || !re!(r"[A-Za-z\u3400-\u9fff]").is_match(&body.text)
            || re!(r"^[A-Z](?:\s+[A-Z])*$").is_match(body.text.trim_matches(ucd::is_space))
            || re!(r"^\d{4,}(?:\s|$)").is_match(&label)
            || label.ends_with([
                '.', '!', '?', '。', '！', '？', ':', '：', ';', '；', ',', '，',
            ])
            || b[2] - b[0] > 0.8 * size[0]
            || containers.iter().any(|&c| {
                geo::axis_overlap(b, c, 0, true) > 0.5 && geo::axis_overlap(b, c, 1, true) > 0.5
            })
        {
            continue;
        }
        if protect
            && (quantity(&label, b, h, lines, &ids) || prose(i, j, &label, b, h, lines, &ids))
        {
            continue;
        }
        if n >= 5
            && let Some(next) = ids
                .iter()
                .copied()
                .filter(|&k| {
                    let o = &lines[k];
                    let r = o.bbox;
                    let dx = r[0] - b[0];
                    !members.contains(&k)
                        && (!protect || !o.title_suppressed)
                        && (dx > h && dx <= 3. * h
                            || dx.abs() <= 0.25 * h
                                && !re!(r"^(?:\d+(?:\.\d+)*\.?|[A-Z])(?:\s|$)")
                                    .is_match(o.text.trim_matches(ucd::is_space)))
                        && (-0.25 * h..=0.75 * h).contains(&(r[1] - b[3]))
                        && geo::center(r)[1] > geo::center(b)[1] + 0.5 * h
                        && r[2] <= b[2] + h
                        && o.bold()
                        && o.font_signature == body.font_signature
                        && (0.9..=1.1).contains(&(o.height(r) / h))
                })
                .min_by(|&a, &b| lines[a].bbox[1].total_cmp(&lines[b].bbox[1]))
        {
            members.push(next)
        }
        let id = l.source_index;
        for k in members {
            lines[k].section(id)
        }
    }
    if !appendix {
        roman(lines, size, containers)
    }
    repaired(lines, size, containers);
}
/// 原框极端膨胀时，在修复后的正文尺度上重新检查标题字重和段前段后距离。
pub(crate) fn repaired(lines: &mut [Item], size: Size, containers: &[Box4]) {
    let heights = lines
        .iter()
        .filter(|l| {
            l.style_scale_repaired
                && l.source_bbox
                    .is_some_and(|b| b[3] - b[1] >= 4. * l.height(l.bbox))
        })
        .map(|l| l.height(l.bbox))
        .collect::<Vec<_>>();
    if heights.len() < 6 {
        return;
    }
    let em = median(heights);
    let ids = available(lines, false);
    for &i in &ids {
        let l = &lines[i];
        let b = l.bbox;
        let t = l.text.trim_matches(ucd::is_space);
        if l.dominant_font_weight.unwrap_or(0.) < 600.
            || l.font_coverage < 0.4
            || !(0.85 * em..=1.5 * em).contains(&l.height(b))
            || !(2..=20).contains(&t.split_whitespace().count())
            || re!(r"^[\d•●▪]").is_match(t)
            || t.ends_with(['.', '!', '?', '。', '！', '？'])
            || l.caption_start
            || l.formula_candidate_only
            || !l.inline_math_regions.is_empty()
            || b[2] - b[0] > 0.85 * size[0]
            || l.enclosed(containers)
        {
            continue;
        }
        let peers = ids.iter().filter(|&&j| i != j).map(|&j| &lines[j]);
        if peers
            .clone()
            .any(|o| geo::axis_overlap(o.bbox, b, 1, true) >= 0.6)
        {
            continue;
        }
        let followers = peers
            .clone()
            .filter(|o| {
                o.dominant_font_weight.unwrap_or(400.) < 600.
                    && (-0.25 * em..=2.5 * em).contains(&(o.bbox[0] - b[0]))
                    && (0.2 * em..=8. * em).contains(&(o.bbox[1] - b[3]))
            })
            .collect::<Vec<_>>();
        if followers.len() < 2 {
            continue;
        }
        let above = peers
            .filter(|o| o.bbox[3] <= b[1] && geo::axis_overlap(o.bbox, b, 0, true) >= 0.2)
            .map(|o| b[1] - o.bbox[3])
            .reduce(f64::min)
            .unwrap_or(em);
        let below = followers
            .iter()
            .map(|o| o.bbox[1] - b[3])
            .reduce(f64::min)
            .unwrap();
        if (0.3 * em..=3. * em).contains(&above) && below <= 2.5 * em {
            lines[i].section(lines[i].source_index)
        }
    }
}
/// 大字号罗马数字与下面的标题和最多两行续题共享同一结构身份。
fn roman(lines: &mut [Item], size: Size, containers: &[Box4]) {
    let ids = available(lines, true);
    let scale = |l: &Item| l.canonical(l.bbox);
    let heights = ids
        .iter()
        .map(|&i| &lines[i])
        .filter(|l| l.text.split_whitespace().count() >= 4)
        .map(scale)
        .collect::<Vec<_>>();
    if heights.len() < 3 {
        return;
    }
    let em = median(heights);
    for &i in &ids {
        let m = &lines[i];
        let h = scale(m);
        let b = m.bbox;
        if !re!(r"^[IVXLCDM]{1,8}\.$").is_match(m.text.trim_matches(ucd::is_space))
            || h < 1.8 * em
            || m.dominant_font_weight.unwrap_or(0.) < 600.
            || m.font_coverage < 0.75
            || b[2] - b[0] > 5. * h
            || m.enclosed(containers)
        {
            continue;
        }
        let Some(j) = ids
            .iter()
            .copied()
            .filter(|&j| {
                let l = &lines[j];
                let r = l.bbox;
                j != i
                    && !l.caption_start
                    && (r[0] - b[0]).abs() <= 0.25 * h
                    && (-0.25 * h..=0.5 * h).contains(&(r[1] - b[3]))
                    && geo::center(r)[1] > geo::center(b)[1] + 0.5 * h
                    && (0.6 * h..=1.4 * h).contains(&scale(l))
                    && scale(l) >= 1.8 * em
                    && l.dominant_font_weight.unwrap_or(0.) >= 600.
                    && l.font_coverage >= 0.75
                    && re!(r"[A-Za-z]{2,}|[\u3400-\u9fff]{2,}").is_match(&l.text)
                    && !re!(r"^[IVXLCDM]+\.?$").is_match(l.text.trim_matches(ucd::is_space))
                    && r[2] - r[0] <= 0.6 * size[0]
                    && !l.enclosed(containers)
            })
            .min_by(|&a, &b| {
                geo::center(lines[a].bbox)[1].total_cmp(&geo::center(lines[b].bbox)[1])
            })
        else {
            continue;
        };
        let label = &lines[j];
        let h = scale(label);
        let mut group = vec![i, j];
        for _ in 0..2 {
            let p = lines[*group.last().unwrap()].bbox;
            let Some(next) = ids
                .iter()
                .copied()
                .filter(|&k| {
                    let l = &lines[k];
                    let r = l.bbox;
                    !group.contains(&k)
                        && !l.caption_start
                        && (r[0] - label.bbox[0]).abs() <= 0.25 * h
                        && (-0.2 * h..=0.4 * h).contains(&(r[1] - p[3]))
                        && geo::center(r)[1] > geo::center(p)[1] + 0.5 * h
                        && l.font_signature == label.font_signature
                        && (0.85..=1.15).contains(&(scale(l) / h))
                        && !l.enclosed(containers)
                })
                .min_by(|&a, &b| lines[a].bbox[1].total_cmp(&lines[b].bbox[1]))
            else {
                break;
            };
            group.push(next);
        }
        let id = m.source_index;
        for k in group {
            lines[k].section(id)
        }
    }
}
