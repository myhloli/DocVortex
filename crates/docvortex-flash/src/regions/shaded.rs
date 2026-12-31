//! 浅色填充或栅格背景可以提供表头列界。重复裁剪框只在阶段序号连续时作为跨行依据。
use super::*;
use docvortex_core::rule_graphics::overlap_member_groups;
/// 先收集各列宽度相近且完全不可见的裁剪路径，排除背景装饰和可见实线。
fn clips(s: &Source, labels: &[&Item], b: Box4, em: f64) -> Option<Vec<Vec<Box4>>> {
    let mut columns = vec![];
    for l in labels {
        let mut boxes = s
            .snap
            .paths
            .iter()
            .filter(|p| p.segment_count == 5 && !p.fill_visible && !p.stroke_visible)
            .map(|p| p.bbox)
            .filter(|p| {
                (p[0] - l.bbox[0]).abs() <= 0.25 * em
                    && (b[1]..b[3]).contains(&p[1])
                    && p[2] <= b[2]
                    && width(*p) >= 3. * em
            })
            .collect::<Vec<_>>();
        if boxes.len() < 6 {
            return None;
        }
        let w = median(boxes.iter().copied().map(width).collect());
        boxes.retain(|&p| (width(p) - w).abs() <= 0.3 * em);
        if boxes.len() < 6 {
            return None;
        }
        columns.push(boxes)
    }
    Some(columns)
}
/// 第二列裁剪框确定各行范围；首列标签必须提供连续阶段编号，区分同一阶段内的续行。
fn stage_grid(s: &Source, labels: &[&Item], b: Box4) -> Option<Vec<Axis>> {
    static NUMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(\d{1,2})[.)、]\s*[A-Za-z\u{3400}-\u{9fff}]").unwrap());
    if labels.len() < 3 {
        return None;
    }
    let em = median(
        s.lines
            .iter()
            .map(|l| l.effective_height)
            .filter(|&h| h > 0.)
            .collect(),
    );
    let columns = clips(s, labels, b, em)?;
    let head = union(labels.iter().map(|l| l.bbox))?;
    let ends = columns
        .iter()
        .map(|col| col.iter().map(|p| p[2]).fold(f64::NEG_INFINITY, f64::max))
        .collect::<Vec<_>>();
    let mut boxes = columns[1]
        .iter()
        .filter(|p| {
            p[1] > head[3]
                && s.lines.iter().any(|l| {
                    (l.bbox[0] - labels[1].bbox[0]).abs() <= 0.25 * em
                        && (p[1]..=p[3]).contains(&cy(l.bbox))
                })
        })
        .collect::<Vec<_>>();
    boxes.sort_by(|a, b| a[1].total_cmp(&b[1]));
    if boxes.len() < 5 || boxes.windows(2).any(|p| p[0][3] >= p[1][1]) {
        return None;
    }
    let mut rows = vec![vec![]; boxes.len()];
    for l in &s.lines {
        if l.angle != 0
            || labels.contains(&l)
            || l.bbox[1] < boxes[0][1] - 0.9 * em
            || l.bbox[3] > b[3]
        {
            continue;
        }
        if let Some(col) = labels.iter().zip(&ends).position(|(x, &end)| {
            (l.bbox[0] - x.bbox[0]).abs() <= 0.3 * em && l.bbox[2] <= end + 0.3 * em
        }) && let Some(row) = boxes
            .partition_point(|p| p[1] - 0.9 * em <= l.bbox[1])
            .checked_sub(1)
        {
            rows[row].push((col, l))
        }
    }
    let mut stages = vec![];
    let mut extents = vec![head];
    for (i, row) in rows.iter().enumerate() {
        if row
            .iter()
            .filter_map(|(j, _)| (*j > 0).then_some(j))
            .collect::<HashSet<_>>()
            .len()
            != labels.len() - 1
        {
            return None;
        }
        if let Some((_, l)) = row
            .iter()
            .filter(|(j, _)| *j == 0)
            .min_by(|a, b| a.1.bbox[1].total_cmp(&b.1.bbox[1]))
        {
            stages.push((i, decimal(&NUMBER.captures(&l.text)?[1])?))
        }
        extents.push(union(row.iter().map(|(_, l)| l.bbox))?)
    }
    if stages.len() < 3
        || stages[0].0 != 0
        || stages.len() == rows.len()
        || stages.windows(2).any(|p| p[1].1 != p[0].1 + 1)
        || extents[1..].windows(2).any(|p| p[0][3] >= p[1][1])
    {
        return None;
    }
    let xs = std::iter::once(b[0])
        .chain(
            ends.iter()
                .zip(&labels[1..])
                .map(|(x, l)| (x + l.bbox[0]) / 2.),
        )
        .chain([b[2]])
        .collect::<Vec<_>>();
    let ys = row_edges(b, &extents);
    let mut grid = grid(b, &xs, &[]);
    for (i, &y) in ys.iter().enumerate() {
        let left = if i < 2 || i == ys.len() - 1 || stages.iter().any(|p| p.0 + 1 == i) {
            b[0]
        } else {
            xs[1]
        };
        grid.push(Axis::horizontal(y, left, b[2]))
    }
    Some(grid)
}
/// 相邻且前后对齐的浅色矩形成组，含大量可见文字的点阵图额外提供一个首行带。
fn headers(cells: &[Box4], boxes: &[Box4], images: &[Box4], em: f64) -> Vec<Box4> {
    let mut sorted = cells.to_vec();
    sorted.sort_by(|a, b| position(*a, *b));
    let mut output = Vec::<Box4>::new();
    for c in sorted {
        if let Some(p) = output.last_mut()
            && (c[1] - p[1]).abs() <= 0.2 * em
            && (c[3] - p[3]).abs() <= 0.2 * em
            && (0.0..=0.2 * em).contains(&(c[0] - p[2]))
        {
            *p = geo::union_pair(*p, c)
        } else {
            output.push(c)
        }
    }
    for (img, ids) in images.iter().zip(overlap_member_groups(boxes, images, 0.9)) {
        if ids.len() >= 20 {
            let top = ids
                .iter()
                .map(|&i| boxes[i][1])
                .fold(f64::INFINITY, f64::min);
            output.push([img[0], top - 0.2 * em, img[2], top + 1.5 * em])
        }
    }
    output.sort_by(|a, b| a[1].total_cmp(&b[1]));
    output
}
/// 同列下一表头截断当前候选，按对齐关系和行内容验证数值行或有横线支持的说明行。
pub(super) fn detect(s: &Source, excluded: &[Box4]) -> Vec<Candidate> {
    static NUMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\d\s.,%$€£()−+/-]+$").unwrap());
    static SMALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,3}$").unwrap());
    let lines = s
        .lines
        .iter()
        .filter(|l| {
            l.angle == 0 && matches!(l.semantic_type.as_deref(), None | Some("header" | "footer"))
        })
        .collect::<Vec<_>>();
    let heights = lines
        .iter()
        .map(|l| l.effective_height)
        .filter(|&h| h > 0.)
        .collect::<Vec<_>>();
    if heights.is_empty() {
        return vec![];
    }
    let em = median(heights);
    let cells = s
        .snap
        .paths
        .iter()
        .filter(|p| {
            p.fill_visible
                && p.segment_count == 5
                && p.fill_rgba
                    .is_some_and(|c| c[..3].iter().all(|&x| x >= 180))
                && (0.5 * em..=2.5 * em).contains(&height(p.bbox))
                && !blocked(p.bbox, excluded, 0.5)
        })
        .map(|p| p.bbox)
        .collect::<Vec<_>>();
    let boxes = lines.iter().map(|l| l.bbox).collect::<Vec<_>>();
    let headers = headers(&cells, &boxes, &s.images, em);
    let mut output = vec![];
    let groups = overlap_member_groups(&boxes, &headers, 0.8);
    let parts = overlap_member_groups(&cells, &headers, 0.9);
    for ((&h, ids), cell_ids) in headers.iter().zip(groups).zip(parts) {
        let mut labels = ids.into_iter().map(|i| lines[i]).collect::<Vec<_>>();
        labels.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
        if !(3..=8).contains(&labels.len())
            || labels.windows(2).any(|p| p[0].bbox[2] + em > p[1].bbox[0])
        {
            continue;
        }
        let mut cells = cell_ids.into_iter().map(|i| cells[i]).collect::<Vec<_>>();
        cells.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let raster = s
            .images
            .iter()
            .any(|&p| geo::overlap(h, p, false) >= 0.9 && p[3] - h[3] >= 8. * em);
        let floor = headers
            .iter()
            .filter(|&&p| p[1] > h[3] + em && geo::axis_overlap(h, p, 0, true) >= 0.8)
            .map(|p| p[1])
            .min_by(f64::total_cmp)
            .unwrap_or(s.size[1]);
        let peers = lines
            .iter()
            .copied()
            .filter(|l| {
                (h[3]..floor).contains(&cy(l.bbox))
                    && l.bbox[0] >= h[0]
                    && l.bbox[2] <= h[2] + 0.25 * em
            })
            .collect();
        let (mut num, mut multiple, mut bottom) = (0, 0, h[3]);
        let mut members = labels.clone();
        let mut extents = vec![union(labels.iter().map(|l| l.bbox)).unwrap()];
        for row in center_rows(peers, 0.5 * em) {
            let p = union(row.iter().map(|l| l.bbox)).unwrap();
            if p[1] - bottom > 2.5 * em {
                break;
            }
            let numeric = row.iter().all(|l| NUMBER.is_match(&l.text));
            if row.iter().any(|l| {
                !(labels
                    .iter()
                    .any(|a| (l.bbox[0] - a.bbox[0]).abs() <= 0.6 * em)
                    || numeric && cells.iter().any(|c| (c[0]..=c[2]).contains(&cx(l.bbox)))
                    || raster
                        && row.len() >= 2
                        && l.effective_height <= em
                        && SMALL.is_match(&l.text))
            }) {
                break;
            }
            if numeric {
                num += 1
            } else if row.len() >= 2 {
                multiple += 1
            } else if !raster && row[0].text.split_whitespace().count() > 5 {
                break;
            }
            bottom = bottom.max(p[3]);
            members.extend(row);
            extents.push(p)
        }
        let count = s
            .drawings
            .iter()
            .filter(|r| {
                r.orientation == Orientation::Horizontal
                    && (h[1]..=bottom + em).contains(&r.bbox[1])
                    && geo::axis_overlap(h, r.bbox, 0, true) >= 0.8
            })
            .take(3)
            .count();
        if !(num >= 3
            || multiple >= 4 && count >= 3
            || multiple >= 8 && raster && labels.iter().all(|l| l.effective_height >= 1.15 * em))
        {
            continue;
        }
        let b = [h[0], h[1], h[2], bottom + 0.2 * em];
        let stage = if raster && multiple >= 8 {
            stage_grid(s, &labels, b)
        } else {
            None
        };
        let certain = stage.is_some();
        let inferred = stage.unwrap_or_else(|| {
            if num < 3 || cells.len() != labels.len() || num + 1 != extents.len() {
                return vec![];
            }
            let xs = cells.iter().map(|c| c[0]).chain([h[2]]).collect::<Vec<_>>();
            grid(b, &xs, &row_edges(b, &extents))
        });
        output.push(Candidate {
            inferred_grid_authoritative: certain,
            preserve_inline_font_styles: certain,
            ..Candidate::with_annotations(b, 8., members, vec![], inferred)
        });
    }
    output
}
