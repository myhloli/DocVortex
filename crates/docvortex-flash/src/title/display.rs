//! 使用参考正文的字高、字重和上下关系识别独立小标题，不把正文中的强调片段拆开。
use super::*;
use geo::axis_overlap;

/// 以同一来源的即时角色读取参照行，保留已被图件认领的行作为字号统计样本。
pub(crate) fn classify(
    lines: &mut [Item],
    reference: &[Item],
    shared: &[Option<usize>],
    size: Size,
    images: &[Box4],
    tables: &[Box4],
    page: usize,
) {
    let regular = reference
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.angle == 0 && l.effective_height > 0. && (words(&l.text) >= 4 || han(&l.text) >= 10)
        })
        .collect::<Vec<_>>();
    if regular.len() < 3 {
        return;
    }
    let body = median(regular.iter().map(|(_, l)| l.effective_height).collect());
    let short = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            (l.angle == 0
                && matches!(l.semantic_type.as_deref(), None | Some("paragraph_title"))
                && !l.caption_start
                && !l.title_suppressed
                && l.font_signature.is_some()
                && (3..=70).contains(&re!(r"[A-Za-z\u3400-\u9fff]").find_iter(&l.text).count())
                && l.text.split_whitespace().count() <= 12
                && !re!(r"[=<>∑∫]|[.!。！;；]$").is_match(l.text.trim_matches(ucd::is_space)))
            .then_some(i)
        })
        .collect::<Vec<_>>();
    let light = short
        .iter()
        .copied()
        .filter(|&i| {
            let l = &lines[i];
            (0.85..=1.25).contains(&(l.effective_height / body))
                && l.dominant_font_weight.is_some_and(|w| w <= 350.)
                && !regular.iter().any(|(_, r)| {
                    r.font_signature == l.font_signature && r.text.split_whitespace().count() >= 12
                })
        })
        .collect::<Vec<_>>();
    for &i in &light {
        let l = &lines[i];
        let h = l.effective_height;
        let b = l.bbox;
        if light
            .iter()
            .filter(|&&j| {
                l.font_signature == lines[j].font_signature
                    && (0.9..=1.1).contains(&(lines[j].effective_height / h))
            })
            .count()
            < 2
        {
            continue;
        }
        let followers = regular
            .iter()
            .filter(|(_, r)| {
                r.font_signature != l.font_signature
                    && (r.bbox[0] - b[0]).abs() <= 0.6 * h
                    && (0.0..=3. * h).contains(&(r.bbox[1] - b[3]))
                    && r.bbox[2] - r.bbox[0] >= b[2] - b[0]
            })
            .count();
        if followers >= 2
            || images.iter().any(|&r| {
                (0.0..=2. * h).contains(&(r[1] - b[3]))
                    && axis_overlap(b, r, 0, true) >= 0.7
                    && ((cx(b) - size[0] / 2.).abs() <= h || (cx(b) - cx(r)).abs() <= h)
            })
        {
            band(lines, &[i])
        }
    }
    for &i in &short {
        let l = &lines[i];
        let b = l.bbox;
        if l.semantic_type.is_none()
            && l.bold()
            && l.effective_height >= 1.25 * body
            && tables.iter().any(|&r| {
                let w = r[2] - r[0];
                (0.3 * body..=2. * body).contains(&(r[1] - b[3]))
                    && (0.2..=0.7).contains(&((b[2] - b[0]) / w.max(0.1)))
                    && (cx(b) - cx(r)).abs() <= 0.05 * w
            })
        {
            band(lines, &[i])
        }
    }
    repeated(lines, &short, body, page);
    let mut labels = vec![];
    for i in short {
        let l = &lines[i];
        let h = l.effective_height;
        let b = l.bbox;
        if l.semantic_type.is_some()
            || !l
                .text
                .trim_end_matches(ucd::is_space)
                .ends_with([':', '：'])
            || !(3..=8).contains(&l.text.split_whitespace().count())
        {
            continue;
        }
        let n = regular
            .iter()
            .filter(|(j, r)| {
                let v = shared.get(*j).copied().flatten().map_or(*r, |k| &lines[k]);
                v.semantic_type.is_none()
                    && (0.8..=1.2).contains(&(v.effective_height / h))
                    && (0.0..=2. * h).contains(&(v.bbox[0] - b[0]))
                    && (0.0..=3. * h).contains(&(v.bbox[1] - b[3]))
                    && l.dominant_font_weight.filter(|&w| w != 0.).unwrap_or(400.)
                        - v.dominant_font_weight.filter(|&w| w != 0.).unwrap_or(400.)
                        >= 100.
            })
            .count();
        if n >= 2 {
            labels.push(i)
        }
    }
    for &i in &labels {
        if labels
            .iter()
            .filter(|&&j| lines[i].font_signature == lines[j].font_signature)
            .count()
            >= 3
        {
            band(lines, &[i])
        }
    }
}
/// 先合并同高、同字体的短片段，再寻找跨行左对齐或居中的大写标题和中文标题。
fn repeated(lines: &mut [Item], short: &[usize], body: f64, page: usize) {
    let large = short.iter().copied().filter(|&i| {
        let l = &lines[i];
        l.effective_height >= 1.4 * body
            && (l.dominant_font_weight.unwrap_or(400.) >= 600. || page > 0 && han(&l.text) >= 3)
    });
    let mut rows: Vec<Vec<usize>> = vec![];
    for i in sorted(lines, large) {
        let l = &lines[i];
        if let Some(row) = rows.iter_mut().rev().find(|r| {
            let first = &lines[r[0]];
            let factor = if han(&l.text) > 0 && r.iter().all(|&j| han(&lines[j].text) > 0) {
                6.
            } else {
                0.5
            };
            first.font_signature == l.font_signature
                && axis_overlap(first.bbox, l.bbox, 1, true) >= 0.75
                && (-0.1 * body..=factor * l.effective_height)
                    .contains(&(l.bbox[0] - bounds(lines, r)[2]))
        }) {
            row.push(i)
        } else {
            rows.push(vec![i])
        }
    }
    let mut bands = vec![];
    while !rows.is_empty() {
        let mut ids = rows.remove(0);
        let head = &lines[ids[0]];
        let h = head.effective_height;
        let mut b = bounds(lines, &ids);
        let mut complete = false;
        while let Some(k) = rows.iter().position(|r| {
            let first = &lines[r[0]];
            let q = bounds(lines, r);
            first.font_signature == head.font_signature
                && (0.9..=1.1).contains(&(first.effective_height / h))
                && (-0.2 * h..=0.6 * h).contains(&(q[1] - b[3]))
                && cy(q) > cy(b) + 0.5 * h
                && ((q[0] - b[0]).abs() <= 0.4 * h || (cx(q) - cx(b)).abs() <= 0.4 * h)
        }) {
            let r = rows.remove(k);
            b = bounds(lines, &r);
            ids.extend(r);
            complete = true
        }
        if complete {
            bands.push(ids)
        }
    }
    for ids in &bands {
        let first = &lines[ids[0]];
        let chinese = page > 0
            && first.text.contains([':', '：'])
            && ids.iter().all(|&i| han(&lines[i].text) >= 3);
        let capital = ids.iter().all(|&i| {
            upper(&lines[i].text) && lines[i].text.bytes().any(|b| b.is_ascii_uppercase())
        }) && bands
            .iter()
            .filter(|r| {
                lines[r[0]].font_signature == first.font_signature
                    && (0.9..=1.1)
                        .contains(&(lines[r[0]].effective_height / first.effective_height))
                    && r.iter().all(|&i| upper(&lines[i].text))
            })
            .count()
            >= 2;
        if chinese || capital {
            band(lines, ids)
        }
    }
}
