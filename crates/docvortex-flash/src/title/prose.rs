//! 区分连续引文、多行行内式正文和独立标题，避免仅凭字重拆段。
use super::*;
use geo::axis_overlap;
/// 多行斜体或粗体引语须具备引号与词数证据；冒号结束的引入语独立保留。
pub(crate) fn quotes(lines: &mut [Item]) {
    let heights = lines
        .iter()
        .filter(|l| l.angle == 0 && l.effective_height > 0.)
        .map(|l| l.effective_height)
        .collect::<Vec<_>>();
    if heights.is_empty() {
        return;
    }
    let em = median(heights);
    let italic = |l: &Item| l.font_signature.as_ref().is_some_and(|f| f.1 & 64 != 0);
    let plain = |l: &Item| {
        l.angle == 0
            && l.semantic_type.is_none()
            && !l.caption_start
            && (0.8..=1.2).contains(&(l.effective_height / em))
    };
    let ids = sorted(
        lines,
        (0..lines.len()).filter(|&i| {
            let l = &lines[i];
            plain(l)
                && l.font_signature.is_some()
                && (italic(l) || l.dominant_font_weight.unwrap_or(400.) >= 600.)
        }),
    );
    let mut rows: Vec<Vec<usize>> = vec![];
    for i in ids {
        let l = &lines[i];
        if let Some(row) = rows.iter_mut().rev().find(|r| {
            let first = &lines[r[0]];
            let last = lines[*r.last().unwrap()].bbox;
            first.font_signature == l.font_signature
                && first.visual_row_id.is_some()
                && first.visual_row_id == l.visual_row_id
                && (l.bbox[0] - last[2]).abs().min((last[0] - l.bbox[2]).abs()) <= 3. * em
        }) {
            row.push(i)
        } else {
            rows.push(vec![i])
        }
    }
    let mut group = new_group(lines);
    while !rows.is_empty() {
        let mut run = vec![rows.remove(0)];
        let first = run[0][0];
        loop {
            let prev = bounds(lines, run.last().unwrap());
            let Some(k) = rows.iter().position(|r| {
                let b = bounds(lines, r);
                lines[r[0]].font_signature == lines[first].font_signature
                    && (-0.15 * em..=0.8 * em).contains(&(b[1] - prev[3]))
                    && axis_overlap(b, prev, 0, true) >= 0.5
            }) else {
                break;
            };
            run.push(rows.remove(k));
        }
        if run.len() < 3 {
            continue;
        }
        let ids = run.iter().flatten().copied().collect::<Vec<_>>();
        let text = ids
            .iter()
            .map(|&i| lines[i].text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let text = text.trim_matches(ucd::is_space);
        if words(text) < 15
            || text.contains(['=', '<', '>', '∑', '∫'])
            || !(italic(&lines[first]) && text.starts_with(['“', '"', '‘'])
                || run.len() >= 6 && re!(r#"[”"]\s*[.!?]?\s*$"#).is_match(text))
        {
            continue;
        }
        let b = bounds(lines, &ids);
        mark(lines, ids, group);
        group += 1;
        let mut previous = (0..lines.len())
            .filter(|&i| {
                let l = &lines[i];
                plain(l)
                    && (0.0..=4. * em).contains(&(b[1] - l.bbox[3]))
                    && axis_overlap(l.bbox, b, 0, true) >= 0.5
            })
            .collect::<Vec<_>>();
        previous.sort_by(|&i, &j| lines[i].bbox[1].total_cmp(&lines[j].bbox[1]));
        let Some(last) = previous.pop() else { continue };
        if !lines[last]
            .text
            .trim_end_matches(ucd::is_space)
            .ends_with(':')
        {
            continue;
        }
        let mut intro = vec![last];
        for i in previous.into_iter().rev() {
            let line = &lines[i];
            let head = &lines[*intro.last().unwrap()];
            if line.font_signature != head.font_signature
                || !(-0.1 * em..=0.8 * em).contains(&(head.bbox[1] - line.bbox[3]))
            {
                break;
            }
            intro.push(i)
        }
        if intro.iter().map(|&i| words(&lines[i].text)).sum::<usize>() >= 6 {
            mark(lines, intro, group);
            group += 1
        }
    }
}
/// 每个轮廓式按宿主行扩充局部区间；同字体且有两个不同公式的连续三行才能确认为正文。
pub(crate) fn inline(lines: &mut [Item], regions: &[(Box4, BTreeSet<i64>)]) {
    if regions.len() < 2 {
        return;
    }
    let ids = sorted(
        lines,
        (0..lines.len()).filter(|&i| {
            let l = &lines[i];
            l.angle == 0
                && l.semantic_type.is_none()
                && !l.caption_start
                && l.paragraph_group.is_none()
                && l.font_signature.is_some()
        }),
    );
    let mut rows: Vec<Vec<usize>> = vec![];
    for i in ids {
        let l = &lines[i];
        if let Some(r) = rows.iter_mut().find(|r| {
            l.visual_row_id.is_some()
                && lines[r[0]].visual_row_id == l.visual_row_id
                && lines[r[0]].font_signature == l.font_signature
        }) {
            r.push(i)
        } else {
            rows.push(vec![i])
        }
    }
    let mut boxes = rows.iter().map(|r| bounds(lines, r)).collect::<Vec<_>>();
    let mut hits = vec![HashSet::new(); rows.len()];
    let mut by_id = HashMap::new();
    for (i, ids) in rows.iter().enumerate() {
        for &j in ids {
            by_id.insert(lines[j].source_index, i);
        }
    }
    for (k, (b, ids)) in regions.iter().enumerate() {
        for j in ids {
            if let Some(&i) = by_id.get(j) {
                boxes[i] = geo::union_pair(boxes[i], *b);
                hits[i].insert(k);
            }
        }
    }
    let mut order = (0..rows.len()).collect::<Vec<_>>();
    order.sort_by(|&a, &b| boxes[a][1].total_cmp(&boxes[b][1]));
    let mut group = new_group(lines);
    let mut p = 0;
    while p < order.len() {
        let start = p;
        let first = &rows[order[p]];
        let em = median(
            first
                .iter()
                .map(|&i| lines[i].height(lines[i].bbox))
                .collect(),
        );
        p += 1;
        while p < order.len() {
            let prev = boxes[order[p - 1]];
            let b = boxes[order[p]];
            let r = &rows[order[p]];
            if lines[r[0]].font_signature != lines[first[0]].font_signature
                || r.iter()
                    .any(|&i| !(0.85..=1.15).contains(&(lines[i].height(lines[i].bbox) / em)))
                || !(-0.15 * em..=0.8 * em).contains(&(b[1] - prev[3]))
                || axis_overlap(prev, b, 0, true) < 0.5
            {
                break;
            }
            p += 1
        }
        let run = &order[start..p];
        let indices = run.iter().flat_map(|&i| rows[i].iter().copied());
        if run.len() >= 3
            && run
                .iter()
                .flat_map(|&i| hits[i].iter())
                .collect::<HashSet<_>>()
                .len()
                >= 2
            && indices
                .clone()
                .map(|i| words(&lines[i].text))
                .sum::<usize>()
                >= 20
        {
            mark(lines, indices, group);
            group += 1
        }
    }
}
use std::collections::BTreeSet;
