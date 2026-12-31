//! 并排图题必须同时有相邻两幅图片、两条独立长横线和完整的字形间隙，拒绝仅按文字切分。
use super::*;
use geo::{axis_overlap, overlap};
/// 匹配同一高度的相邻图和其上的长规则线，避免跨过已有表格。
fn pairs(
    drawings: &[PdfDrawingLine],
    images: &[Box4],
    tables: &[Box4],
    size: Size,
    em: f64,
) -> Vec<(Box4, Box4)> {
    let min = (8. * em).max(0.18 * size[0]);
    let rules = drawings
        .iter()
        .filter(|r| {
            r.orientation == Orientation::Horizontal
                && width(r.bbox) >= min
                && !tables
                    .iter()
                    .any(|&b| geo::contains(b, geo::center(r.bbox)))
        })
        .map(|r| r.bbox)
        .collect::<Vec<_>>();
    if rules.len() < 2 {
        return vec![];
    }
    let mut images = images
        .iter()
        .copied()
        .filter(|&b| !tables.iter().any(|&r| overlap(b, r, true) >= 0.5))
        .collect::<Vec<_>>();
    images.sort_by(|a, b| a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1])));
    let above = |b: Box4| {
        rules.iter().copied().filter(move |&r| {
            axis_overlap(r, b, 0, true) >= 0.8 && (-0.25 * em..=3. * em).contains(&(b[1] - r[3]))
        })
    };
    let mut out = vec![];
    for (i, &a) in images.iter().enumerate() {
        for &b in &images[i + 1..] {
            if a[2] >= b[0]
                || axis_overlap(a, b, 1, false) < 0.7 * height(a).min(height(b)).max(0.1)
            {
                continue;
            }
            for l in above(a) {
                for r in above(b) {
                    if (cy(l) - cy(r)).abs() <= 0.5 * em
                        && (0.5 * em..=5. * em).contains(&(r[0] - l[2]))
                        && !out.contains(&(l, r))
                    {
                        out.push((l, r))
                    }
                }
            }
        }
    }
    out
}
/// 只使用真实、可见、落在纸面范围内的字形判定分界。
fn glyph(c: &Char, size: Size) -> Option<Box4> {
    if !lines::printable(&c.text) {
        return None;
    }
    geo::clip(geo::normalize(Some(c.bbox.0), false), size)
}
/// 两边至少各有三个字形、四个字高宽度，且线间隙必须完整落在字形空隙里。
fn boundary(
    row: &[&Item],
    (l, r): (Box4, Box4),
    tables: &[Box4],
    size: Size,
    em: f64,
) -> Option<f64> {
    if row.iter().any(|m| m.semantic_type != row[0].semantic_type) {
        return None;
    }
    let b = union(row.iter().map(|m| m.bbox))?;
    if tables.iter().any(|&t| lines::merge::intersects(t, b))
        || !(-0.2 * em..=1.5 * em).contains(&(l[1].min(r[1]) - b[3]))
    {
        return None;
    }
    let mid = 0.5 * (l[2] + r[0]);
    let mut a = vec![];
    let mut z = vec![];
    for g in row
        .iter()
        .flat_map(|m| m.chars.iter())
        .filter_map(|c| glyph(c, size))
    {
        let x = cx(g);
        if x < l[0] - em || x > r[2] + em {
            return None;
        }
        if x < mid {
            a.push(g)
        } else if x > mid {
            z.push(g)
        }
    }
    if a.len() < 3 || z.len() < 3 {
        return None;
    }
    let left = union(a)?;
    let right = union(z)?;
    (width(left).min(width(right)) >= 4. * em
        && right[0] - left[2] >= 0.75 * em
        && left[2] <= l[2]
        && r[0] <= right[0])
        .then_some(mid)
}
/// 按真实字符区间重建各图的题注；字符不足时维持原生整行。
pub(crate) fn split(
    mut lines: Vec<Item>,
    drawings: &[PdfDrawingLine],
    images: &[Box4],
    tables: &[Box4],
    size: Size,
    start: i64,
) -> Result<Vec<Item>> {
    if images.len() < 2 {
        return Ok(lines);
    }
    let horizontal = lines
        .iter()
        .filter(|l| l.angle == 0 && l.effective_height > 0.);
    let heights = horizontal
        .clone()
        .map(|l| l.effective_height)
        .collect::<Vec<_>>();
    if heights.is_empty() {
        return Ok(lines);
    }
    let em = median(heights);
    let rules = pairs(drawings, images, tables, size, em);
    if rules.is_empty() {
        return Ok(lines);
    }
    let mut rows = indexmap::IndexMap::<usize, Vec<&Item>>::new();
    for l in horizontal {
        if let Some(i) = l.visual_row_id {
            rows.entry(i).or_default().push(l)
        }
    }
    let mut next = page::resplit::following(&lines).max(start);
    let mut consumed = Ids::new();
    let mut output = vec![];
    let mut any = false;
    for (id, mut row) in rows {
        let mut cuts: Vec<f64> = vec![];
        for &pair in &rules {
            if let Some(x) = boundary(&row, pair, tables, size, em)
                && cuts.iter().all(|&a| (x - a).abs() > 0.5 * em)
            {
                cuts.push(x)
            }
        }
        if cuts.is_empty() {
            continue;
        }
        any = true;
        cuts.sort_by(f64::total_cmp);
        row.sort_by(|a, b| {
            a.bbox[0]
                .total_cmp(&b.bbox[0])
                .then(a.run_index.cmp(&b.run_index))
                .then(a.source_index.cmp(&b.source_index))
        });
        let chars = row.iter().flat_map(|m| m.chars.iter()).collect::<Vec<_>>();
        let mut starts = cuts
            .iter()
            .filter_map(|&x| {
                chars
                    .iter()
                    .position(|c| glyph(c, size).is_some_and(|b| cx(b) > x))
            })
            .collect::<Vec<_>>();
        if starts.is_empty() {
            continue;
        }
        starts.sort_unstable();
        starts.dedup();
        starts.insert(0, 0);
        starts.push(chars.len());
        let mut rebuilt = vec![];
        for (i, p) in starts.windows(2).enumerate() {
            let slice = &chars[p[0]..p[1]];
            let Some(b) = union(slice.iter().filter_map(|c| glyph(c, size))) else {
                continue;
            };
            let text = page::resplit::cleaned(slice.iter().copied());
            if text.is_empty() {
                continue;
            }
            let mut m = row[i.min(row.len() - 1)].clone();
            if i >= row.len() {
                m.source_index = next;
                next += 1
            }
            m.text = text;
            m.bbox = b;
            m.chars = slice.iter().map(|&c| c.clone()).collect();
            m.visual_row_id = Some(id);
            m.run_index = i;
            m.split_from_row = true;
            m.preserve_split_boundary = true;
            m.refresh_marker();
            m.fill(size)?;
            rebuilt.push(m)
        }
        if rebuilt.len() >= 2 {
            consumed.extend(row.iter().map(|r| r.source_index));
            output.extend(rebuilt)
        }
    }
    if any {
        lines.retain(|l| !consumed.contains(&l.source_index));
        lines.extend(output);
        lines.sort_by(|a, b| {
            a.angle
                .cmp(&b.angle)
                .then_with(|| a.bbox[1].total_cmp(&b.bbox[1]))
                .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
                .then(a.source_index.cmp(&b.source_index))
        })
    }
    Ok(lines)
}
/// 校正后才落入图件的标签归给最小的合格容器，同批投影防止标注在正文中重复出现。
pub(crate) fn reclaim(
    s: &Source,
    lines: &mut Vec<Item>,
    images: &mut [&mut Value],
    strong: &[Box4],
) -> Result<()> {
    if images.is_empty() {
        return Ok(());
    }
    let mut members = vec![vec![]; images.len()];
    let mut consumed = Ids::new();
    let boxes = images.iter().map(|v| bbox(v)).collect::<Vec<_>>();
    for l in lines
        .iter()
        .filter(|l| l.semantic_type.is_none() && !annotations::strong(&l.text))
    {
        if let Some((i, _)) = boxes
            .iter()
            .copied()
            .enumerate()
            .filter(|&(_, b)| {
                overlap(l.ink(), b, false) >= 0.98
                    && (allows(s, l, b)
                        || strong
                            .iter()
                            .copied()
                            .filter(|&r| overlap(r, b, false) >= 0.95)
                            .map(geo::area)
                            .sum::<f64>()
                            >= 0.25 * geo::area(b))
            })
            .min_by(|a, b| geo::area(a.1).total_cmp(&geo::area(b.1)))
        {
            members[i].push(l);
            consumed.insert(l.source_index);
        }
    }
    for (v, rows) in images.iter_mut().zip(members) {
        if rows.is_empty() {
            continue;
        }
        let projected = content(&rows, s.size, true)?;
        v["content"] = [v["content"].as_str().unwrap_or(""), projected.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
            .into();
        lines::retain_members(v, rows.into_iter(), s.roles.diagnostics)
    }
    lines.retain(|l| !consumed.contains(&l.source_index));
    Ok(())
}
