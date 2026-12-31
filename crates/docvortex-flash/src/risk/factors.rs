//! 检查数值网格碎片、多栏折返和图文交错，物理顺序取自页内原始下标。
use super::*;
/// 以数值右端为列轨，连续四行的独立数字至少应有四条稳定轨迹。
pub(super) fn grid(bs: &Located) -> Option<Risk> {
    let assets = bs
        .iter()
        .filter(|b| crop(b.k) || b.k == "table")
        .map(|p| p.b)
        .collect::<Vec<_>>();
    let mut cells = bs
        .iter()
        .filter(|p| {
            p.k == "text"
                && (0.005..=0.055).contains(&depth(p.b))
                && width(p.b) <= 0.12
                && p.line_count() <= 1
                && re!(r"^[+\-−]?\d[\d.,%‰+\-−/\s]*$").is_match(p.text.trim_matches(ucd::is_space))
                && !assets.iter().any(|&b| geo::overlap(p.b, b, false) >= 0.50)
        })
        .map(|p| p.b)
        .collect::<Vec<_>>();
    if cells.len() < 16 {
        return None;
    }
    let h = median(cells.iter().copied().map(depth).collect());
    let tolerance = f64::min(0.008, 0.4 * h);
    cells.sort_by(|&a, &b| mid(a).total_cmp(&mid(b)));
    let mut tracks = vec![];
    let mut left = cells.as_mut_slice();
    while !left.is_empty() {
        let y = mid(left[0]);
        let stop = left.partition_point(|&b| mid(b) - y <= tolerance);
        let (row, other) = left.split_at_mut(stop);
        left = other;
        if row.len() < 4 {
            continue;
        }
        row.sort_by(|a, b| a[2].total_cmp(&b[2]));
        let mut edges = Vec::new();
        for c in row {
            if edges
                .last()
                .is_none_or(|&x| c[0] - x >= 0.004 && c[2] - x > 0.024)
            {
                edges.push(c[2]);
            }
        }
        if edges.len() >= 4 {
            tracks.push((y, edges));
        }
    }
    for group in tracks.windows(4) {
        if group.windows(2).any(|w| w[1].0 - w[0].0 > 2.5 * h) {
            continue;
        }
        let common = group[0]
            .1
            .iter()
            .copied()
            .filter(|&x| {
                group[1..]
                    .iter()
                    .all(|(_, edges)| edges.iter().any(|&e| (x - e).abs() <= 0.012))
            })
            .collect::<Vec<_>>();
        if common.len() >= 4 && common[common.len() - 1] - common[0] >= 0.2 {
            return Some((
                60,
                format!(
                    "4 行独立数值正文重复对齐到 {} 个列轨，首行位于页高 {:0.1}%",
                    common.len(),
                    100. * group[0].0
                ),
            ));
        }
    }
    None
}
/// 连续三段在横向折返时，检查中间是否存在真正横跨栏沟的分隔内容。
pub(super) fn column(bs: &Located) -> Option<Risk> {
    let body = bs
        .iter()
        .copied()
        .filter(|p| prose(p.k) && width(p.b) >= 0.12 && depth(p.b) >= 0.022 && p.lines.len() >= 2)
        .collect::<Vec<_>>();
    let mut moderate = None;
    for [a, m, c] in body.array_windows::<3>() {
        let (first, other, last) = (a.b, m.b, c.b);
        if (first[0] - last[0]).abs() > 0.05 || x_overlap(first, last) < 0.75 {
            continue;
        }
        let side = geo::union_pair(first, last);
        let g = gap(side, other);
        if width(side).min(width(other)) < 0.6 * width(side).max(width(other))
            || !(0.012..=0.15).contains(&g)
            || y_overlap(side, other) < 0.4
            || last[1] - first[3] > 0.09
            || y_overlap(last, other) < 0.2
        {
            continue;
        }
        let bounds = geo::union_pair(side, other);
        if bs.iter().any(|p| {
            a.i < p.i
                && p.i < c.i
                && (crop(p.k)
                    || prose(p.k)
                    || matches!(
                        p.k,
                        "code"
                            | "algorithm"
                            | "doc_title"
                            | "paragraph_title"
                            | "table"
                            | "equation"
                    ))
                && bounds[1] < mid(p.b)
                && mid(p.b) < bounds[3]
                && x_overlap(p.b, side) >= 0.5
                && x_overlap(p.b, other) >= 0.5
        }) {
            continue;
        }
        let direction = if side[2] < other[0] {
            "左→右→左"
        } else {
            "右→左→右"
        };
        let reason = format!(
            "同一正文带的多行段按 {direction} 排列，栏沟宽 {:0.1}%，区域 {}",
            g * 100.,
            region(bounds)
        );
        if y_overlap(last, other) >= 0.55 && depth(last).min(depth(other)) >= 0.045 {
            return Some((60, reason));
        }
        moderate = Some((30, reason));
    }
    moderate
}
/// 给并排图各找一条贴紧下沿的独立说明，排除跨栏共用的题注。
pub(super) fn order(bs: &Located) -> Option<Risk> {
    let images = bs
        .iter()
        .copied()
        .filter(|p| crop(p.k) && geo::area(p.b) >= 0.012)
        .collect::<Vec<_>>();
    if images.len() < 2 {
        return None;
    }
    let mut labels = bs
        .iter()
        .copied()
        .filter(|p| {
            matches!(p.k, "paragraph_title" | "text")
                && p.text
                    .chars()
                    .filter(|&c| ucd::is_alpha(c) || ucd::is_numeric(c))
                    .take(5)
                    .count()
                    == 5
        })
        .collect::<Vec<_>>();
    labels.sort_by(|a, b| a.b[1].total_cmp(&b.b[1]));
    let mut pairs = Vec::new();
    for p in images {
        let a = p.b;
        let start = labels.partition_point(|l| l.b[1] < a[3] - 0.002);
        if let Some(label) = labels[start..]
            .iter()
            .take_while(|l| l.b[1] <= a[3] + 0.025)
            .find(|l| {
                geo::axis_overlap(a, l.b, 0, false) >= 0.9 * width(l.b)
                    && width(l.b) >= 0.2 * width(a)
            })
        {
            pairs.push((p.i, label.i, a))
        }
    }
    for (i, &(first, caption, left)) in pairs.iter().enumerate() {
        for &(other, next, right) in &pairs[i + 1..] {
            if other < caption
                && other < next
                && gap(left, right) > 0.
                && y_overlap(left, right) >= 0.75
            {
                return Some((
                    30,
                    format!(
                        "并列图文顺序折返，图块 {first} 的独立说明 {caption} 位于另一图块 {other} 后，区域 {}",
                        region(geo::union_pair(left, right))
                    ),
                ));
            }
        }
    }
    None
}
