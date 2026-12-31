//! 公式和图像的归属冲突。坐标按轴比较，避免用归一化后的长宽比猜测物理尺寸。
use super::*;
/// 返回面积较小框在前的有序对，相同面积保留输入先后。
fn smaller(a: Box4, b: Box4) -> (Box4, Box4) {
    if geo::area(a) <= geo::area(b) {
        (a, b)
    } else {
        (b, a)
    }
}
/// 从按上沿排序的公式中查找独立公式的重叠，多个小交点按原规则合并计分。
fn overlapping(eqs: &[Box4]) -> Option<Risk> {
    let mut best = None::<Risk>;
    let mut count = 0u32;
    let mut tiny = 0;
    for (i, &a) in eqs.iter().enumerate() {
        for &b in eqs[i + 1..].iter().take_while(|b| b[1] < a[3]) {
            let (s, l) = smaller(a, b);
            let fraction = geo::overlap(s, l, false);
            if fraction < 0.25 {
                continue;
            }
            let points = if fraction >= 0.5 {
                if geo::area(s) < 0.0012f64.min(0.08 * geo::area(l)) {
                    tiny += 1;
                    22
                } else {
                    60
                }
            } else {
                let inter = geo::intersection(a, b);
                if (width(inter) < 0.01 || depth(inter) < 0.004) && geo::area(inter) < 0.0005 {
                    continue;
                }
                12u32.max((45. * fraction).round_ties_even() as u32)
            };
            count += 1;
            if best.as_ref().is_none_or(|b| points > b.0) {
                best = Some((
                    points,
                    format!(
                        "两个独立公式框交叠 {:0.0}%（按较小框面积），区域 {}",
                        100. * fraction,
                        region(geo::union_pair(a, b))
                    ),
                ));
            }
            if points == 60 {
                return best;
            }
        }
    }
    let (points, reason) = best?;
    if count > 1 {
        Some((
            if tiny >= 2 {
                60
            } else {
                points + 2 * (count - 1).min(2)
            },
            format!("{count} 对独立公式框交叠；{reason}"),
        ))
    } else {
        Some((points, reason))
    }
}
/// 正文块内部多处展示式同时与正文行争占版面时才报告内嵌冲突。
fn embedded(bs: &Located, eqs: &[Box4]) -> Option<Risk> {
    if eqs.len() < 3 {
        return None;
    }
    let h = eqs.iter().copied().map(depth).fold(0., f64::max);
    let mut best = None;
    for block in bs.iter().filter(|p| p.k == "text" && p.lines.len() >= 3) {
        let b = block.b;
        let start = eqs.partition_point(|e| e[1] < b[1] - 0.3 * h);
        let mut count = 0;
        let mut shared = 0;
        let mut near = 0;
        for &e in eqs[start..].iter().take_while(|e| e[1] < b[3]) {
            if geo::overlap(e, b, false) < 0.70 {
                continue;
            }
            count += 1;
            let mut aligned = block
                .lines
                .iter()
                .copied()
                .filter(|&l| y_overlap(e, l) >= 0.60);
            shared += usize::from(aligned.clone().any(|l| x_overlap(e, l) >= 0.50));
            near += usize::from(aligned.any(|l| gap(e, l) <= 0.055));
        }
        if count < 3 {
            continue;
        }
        if shared >= 2 {
            return Some((
                60,
                format!(
                    "{count} 个公式裁片落进同一正文块并与正文行交叠，正文框 {}",
                    region(b)
                ),
            ));
        }
        if near >= 3 {
            best = Some((
                30,
                format!(
                    "{count} 个公式裁片插在同一正文块的多个物理行中，正文框 {}",
                    region(b)
                ),
            ))
        }
    }
    best
}
/// 评分只使用公式抢占；详细复盘还要检查无正文整页图、连续图块等图像问题。
pub(super) fn equations(bs: &Located, all: bool) -> Option<Risk> {
    let mut eqs = bs
        .iter()
        .filter(|p| p.k == "equation")
        .map(|p| p.b)
        .collect::<Vec<_>>();
    eqs.sort_by(|a, b| a[1].total_cmp(&b[1]));
    let mut best = overlapping(&eqs);
    if best.as_ref().is_some_and(|r| r.0 == 60) {
        return best;
    }
    if !all {
        if let Some(r) = embedded(bs, &eqs)
            && best.as_ref().is_none_or(|b| r.0 > b.0)
        {
            return Some(r);
        }
        return best;
    }
    let images = bs
        .iter()
        .filter(|p| crop(p.k))
        .map(|p| p.b)
        .collect::<Vec<_>>();
    if !bs.iter().any(|p| prose(p.k)) {
        for (i, &a) in images.iter().enumerate() {
            if width(a) < 0.94 || depth(a) < 0.94 {
                continue;
            }
            for (j, &b) in images.iter().enumerate() {
                if i != j && geo::area(b) >= 0.08 && geo::overlap(b, a, false) >= 0.95 {
                    return Some((
                        60,
                        format!(
                            "无独立正文的近整页图面又导出内部大裁片，内部框 {}",
                            region(b)
                        ),
                    ));
                }
            }
        }
    }
    if let Some(r) = composition(bs, images)
        && best.as_ref().is_none_or(|b| r.0 > b.0)
    {
        if r.0 == 60 {
            return Some(r);
        }
        best = Some(r);
    }
    if let Some(r) = embedded(bs, &eqs) {
        return Some(r);
    }
    let wide = eqs
        .iter()
        .filter(|&&b| {
            width(b) >= 0.75 && b[0].min(1. - b[2]) <= 0.035 && (b[0] - (1. - b[2])).abs() >= 0.08
        })
        .collect::<Vec<_>>();
    if wide.len() >= 4 && wide.len() * 2 >= bs.len() {
        let first = *wide[0];
        if wide
            .iter()
            .filter(|b| (b[0] - first[0]).abs() <= 0.012 && (b[2] - first[2]).abs() <= 0.012)
            .count()
            >= 4
        {
            return Some((
                30,
                format!(
                    "{} 个相似的通宽公式裁片对齐到页边，首个框 {}",
                    wide.len(),
                    region(first)
                ),
            ));
        }
    }
    best
}

/// 相接边必须足够长，同时排除中段存在题注或文字的相邻图。
fn seam(a: Box4, b: Box4, axis: usize, dividers: &[Box4]) -> Option<f64> {
    let j = 1 - axis;
    let d = b[axis] - a[axis + 2];
    let shorter = (a[axis + 2] - a[axis]).min(b[axis + 2] - b[axis]);
    if !(-0.10 * shorter..=0.008f64.min(0.25 * shorter)).contains(&d) {
        return None;
    }
    let (left, right) = (a[j].max(b[j]), a[j + 2].min(b[j + 2]));
    let (s, t) = (a[j + 2] - a[j], b[j + 2] - b[j]);
    if right - left < (0.75 * s.min(t)).max(0.45 * s.max(t)) {
        return None;
    }
    let edge = (b[axis] + a[axis + 2]) * 0.5;
    if dividers.iter().any(|&q| {
        (geo::center(q)[axis] - edge).abs() <= (0.5 * d).max(0.005)
            && q[j + 2].min(right) - q[j].max(left) >= 0.55 * (right - left).min(q[j + 2] - q[j])
    }) {
        return None;
    }
    Some(d)
}
type Runs = HashMap<[u64; 4], (usize, Box4)>;
/// 用归一化坐标去重同框节点，按边方向更新最长连续拼接序列。
fn extend(runs: &mut Runs, a: Box4, b: Box4) -> Option<(usize, Box4)> {
    let key = |v: Box4| v.map(|x| if x == 0. { 0 } else { x.to_bits() });
    let (n, r) = runs.get(&key(a)).copied().unwrap_or((1, a));
    if runs.get(&key(b)).is_some_and(|v| v.0 > n) {
        return None;
    }
    let next = (n + 1, geo::union_pair(r, b));
    runs.insert(key(b), next);
    Some(next)
}
/// 普通相接图列和窄条图列分别计数，窄条图至少四块才算强证据。
fn joined(edges: &mut [(Box4, Box4, f64)], axis: usize) -> Option<Risk> {
    edges.sort_by(|a, b| a.0[axis].total_cmp(&b.0[axis]));
    let mut runs = Runs::new();
    let mut thin = Runs::new();
    let mut best = None;
    let j = 1 - axis;
    for &(a, b, d) in edges.iter() {
        if let Some((n, bounds)) = extend(&mut runs, a, b)
            && n >= 3
        {
            let direction = if axis == 0 { "横向" } else { "纵向" };
            best = Some((
                30,
                format!(
                    "{n} 个图块沿{direction}连续拼接且无独立分隔，区域 {}",
                    region(bounds)
                ),
            ))
        }
        if d.abs() <= 0.004
            && [a, b]
                .iter()
                .all(|q| q[axis + 2] - q[axis] <= 0.022 && q[j + 2] - q[j] >= 0.25)
            && let Some((n, bounds)) = extend(&mut thin, a, b)
            && n >= 4
        {
            return Some((60, format!("{n} 个窄图块连续紧贴，区域 {}", region(bounds))));
        }
    }
    best
}
/// 题注明确归属或只邻近一张图时，保护该图免受独立图块覆盖判定。
fn composition(bs: &Located, mut images: Vec<Box4>) -> Option<Risk> {
    images.retain(|&b| geo::area(b) >= 0.003 && width(b).min(depth(b)) < 0.94);
    if images.len() < 2 {
        return None;
    }
    images.sort_by(|a, b| a[1].total_cmp(&b[1]));
    let mut labeled = vec![];
    let mut dividers = Vec::new();
    for p in bs {
        let b = p.b;
        if matches!(
            p.k,
            "caption" | "image_caption" | "chart_caption" | "doc_title" | "paragraph_title"
        ) {
            if let Some(owner) = geo::normalize(
                p.raw.get("_native_annotation_parent_bbox").and_then(bounds),
                true,
            ) {
                labeled.push(owner)
            } else {
                let mut candidates = images.iter().copied().filter(|&a| {
                    x_overlap(b, a) >= 0.6
                        && (0.0..=0.025).contains(&(b[1] - a[3]).max(a[1] - b[3]))
                });
                if let Some(a) = candidates.next()
                    && candidates.next().is_none()
                {
                    labeled.push(a)
                }
            }
            dividers.push(b);
        } else if prose(p.k) {
            if p.lines.is_empty() {
                dividers.push(b)
            } else {
                dividers.extend_from_slice(&p.lines)
            }
        }
    }
    let mut connections = [vec![], vec![]];
    let mut best = None;
    let labeled = images
        .iter()
        .map(|b| labeled.contains(b))
        .collect::<Vec<_>>();
    for (i, &a) in images.iter().enumerate() {
        for (j, &b) in images
            .iter()
            .enumerate()
            .skip(i + 1)
            .take_while(|(_, b)| b[1] <= a[3] + 0.008)
        {
            if labeled[i] && labeled[j] {
                continue;
            }
            let (s, l) = smaller(a, b);
            let f = geo::overlap(s, l, false);
            if f >= 0.5
                && geo::area(s) >= 0.15 * geo::area(l)
                && !labeled[if s == a { i } else { j }]
            {
                best = Some((
                    30,
                    format!(
                        "无独立题注的图块有 {:0.0}% 面积被另一图块覆盖，区域 {}",
                        f * 100.,
                        region(geo::union_pair(a, b))
                    ),
                ))
            }
            for (axis, edges) in connections.iter_mut().enumerate() {
                let (before, after) = if a[axis] <= b[axis] { (a, b) } else { (b, a) };
                if let Some(d) = seam(before, after, axis, &dividers) {
                    edges.push((before, after, d))
                }
            }
        }
    }
    for (axis, edges) in connections.iter_mut().enumerate() {
        if let Some(r) = joined(edges, axis) {
            if r.0 == 60 {
                return Some(r);
            }
            best = Some(r)
        }
    }
    best
}
