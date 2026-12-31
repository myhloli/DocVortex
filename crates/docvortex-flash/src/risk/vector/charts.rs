//! 原生图表只以未被现有容器解释的可见路径为证据。
use super::*;
use diagnostics::coverage;
/// 在有效轴范围内检查至少七个有颜色、有纵横分布的离散点。
fn scatter(rect: Box4, dots: &[Box4]) -> Option<usize> {
    let points = dots
        .iter()
        .filter(|b| rect[0] <= b[0] && b[2] <= rect[2] && rect[1] <= b[1] && b[3] <= rect[3])
        .map(|&b| geo::center(b).map(|v| v.round_ties_even() as i64))
        .collect::<HashSet<_>>();
    if points.len() < 7 {
        return None;
    }
    for (i, d) in [0.35 * width(rect), 0.22 * depth(rect)]
        .into_iter()
        .enumerate()
    {
        let axis = points.iter().map(|a| a[i]).collect::<HashSet<_>>();
        if axis.len() < 5 || (*axis.iter().max()? - *axis.iter().min()?) as f64 <= d {
            return None;
        }
    }
    Some(points.len())
}
/// 计算箭头与短矩形的连接，把每个节点的相邻点按绘制次序记录。
fn diagram(
    mut nodes: Vec<Box4>,
    covers: &[Box4],
    paths: &Paths,
    vertical: &[Box4],
    size: Size,
) -> Option<String> {
    nodes.retain(|&b| coverage(b, covers) < 0.5 * geo::area(b));
    let mut tips = HashMap::<i64, Vec<Size>>::new();
    for p in paths {
        let [x, t, r, b] = p.bbox;
        if p.fill_visible
            && matches!(p.segment_count, 3 | 4)
            && (0.6..=7.).contains(&(r - x))
            && (0.6..=7.).contains(&(b - t))
        {
            for col in x as i64..=r as i64 {
                tips.entry(col).or_default().push([t, b])
            }
        }
    }
    let mut neighbours = IndexMap::<usize, HashSet<usize>>::new();
    for &[x, y, r, b] in vertical {
        if !(0.009 * size[1]..=0.3 * size[1]).contains(&(b - y)) {
            continue;
        }
        let mid = (x + r) / 2.;
        let (mut top, mut end) = (y, b);
        for &[t, z] in tips.get(&(mid as i64)).into_iter().flatten() {
            if (z - y).abs() < 1. {
                top = top.min(t)
            }
            if (t - b).abs() < 1. {
                end = end.max(z)
            }
        }
        let local = nodes
            .iter()
            .enumerate()
            .filter(|(_, a)| a[0] + 1. < mid && mid < a[2] - 1.);
        let below = local
            .clone()
            .filter(|(_, a)| (a[1] - end).abs() < 2.)
            .map(|s| s.0)
            .collect::<Vec<_>>();
        for (i, _) in local.filter(|(_, a)| (a[3] - top).abs() < 2.) {
            for &j in &below {
                neighbours.entry(i).or_default().insert(j);
                neighbours.entry(j).or_default().insert(i);
            }
        }
    }
    for (i, ids) in neighbours {
        if ids
            .iter()
            .map(|&j| geo::center(nodes[j]).map(|x| (x / 4.).round_ties_even() as i64))
            .collect::<HashSet<_>>()
            .len()
            < 2
        {
            continue;
        }
        let b = ids
            .into_iter()
            .fold(nodes[i], |r, j| geo::union_pair(r, nodes[j]));
        if geo::area(b) > 0.038 * (size[0] * size[1]) {
            return Some(format!(
                "多个带框节点有跨空白的连线，图面未被承接，区域 {} pt",
                tuple(b)
            ));
        }
    }
    None
}
/// 用曲线、散点、坐标轴及外框区分普通装饰线与未归属图表。
pub(super) fn detect(
    objects: &[Object],
    size: Size,
    horizontal: &[Box4],
    vertical: &[Box4],
    paths: &Paths,
    reader: &dyn Evidence,
) -> Option<(&'static str, String)> {
    let [w, h] = size;
    let area = w * h;
    let covers = objects
        .iter()
        .filter(|p| owner(p.k) || (p.k == "text" && p.t.chars().count() > 90))
        .map(|p| absolute(p.b, size))
        .collect::<Vec<_>>();
    let (mut frames, mut nodes, mut traces, mut dots) = (vec![], vec![], vec![], vec![]);
    for p in paths {
        let b = p.bbox;
        let (u, v) = (width(b), depth(b));
        if u <= 0. || v <= 0. {
            continue;
        }
        if (!p.rectangle_bboxes.is_empty() || p.segment_count <= 6)
            && (0.02 * area..=0.78 * area).contains(&(u * v))
            && u > 0.15 * w
            && v > 0.07 * h
        {
            frames.push(b)
        }
        if (4..=28).contains(&p.segment_count)
            && 0.045 * w < u
            && u < 0.65 * w
            && 0.016 * h < v
            && v < 0.29 * h
            && 1.1 < u / v
            && u / v < 18.
        {
            nodes.push(b)
        }
        if p.stroke_visible && p.segment_count >= 8 && u > 0.1 * w && v > 0.021 * h {
            traces.push(b)
        }
        if p.fill_visible
            && p.fill_rgba.is_some_and(|c| chroma(c) > 18)
            && p.segment_count >= 10
            && (2.0..=0.04 * w).contains(&u)
            && (0.7..=1.45).contains(&(u / v))
        {
            dots.push(b)
        }
    }
    for items in [&mut frames, &mut nodes, &mut traces] {
        items.sort_by(box_order);
        items.dedup();
    }
    frames.sort_by(|&a, &b| geo::area(b).total_cmp(&geo::area(a)));
    for b in frames.into_iter().take(64) {
        let [x, y, r, t] = b;
        let (u, v) = (width(b), depth(b));
        if coverage(b, &covers) >= 0.45 * u * v {
            continue;
        }
        if !horizontal.iter().any(|a| {
            a[0] <= x + 0.18 * u && a[2] >= r - 0.18 * u && (y - 2.0..=t + 2.).contains(&a[1])
        }) || !vertical.iter().any(|a| {
            a[1] <= y + 0.18 * v && a[3] >= t - 0.18 * v && (x - 2.0..=r + 2.).contains(&a[0])
        }) {
            continue;
        }
        if traces
            .iter()
            .filter(|&&a| {
                geo::overlap(a, b, false) > 0.9 && width(a) > 0.4 * u && depth(a) > 0.1 * v
            })
            .take(2)
            .count()
            >= 2
        {
            return Some((
                "missing_chart",
                format!(
                    "有坐标轴及多条独立走势的图面缺少对应容器，区域 {} pt",
                    reader.vector_region(b, None)
                ),
            ));
        }
        if let Some(count) = scatter(b, &dots) {
            return Some((
                "missing_chart",
                format!(
                    "带轴区域中的 {count} 个散点没有图面承接，区域 {} pt",
                    reader.vector_region(b, None)
                ),
            ));
        }
    }
    if (3..=300).contains(&nodes.len()) {
        return diagram(nodes, &covers, paths, vertical, size).map(|s| ("missing_diagram", s));
    }
    None
}
/// 按笔画跨度连接未被图或公式承接的短斜线，还须多组邻近标签共同佐证。
pub(super) fn chains(objects: &[Object], size: Size, paths: &Paths) -> Option<String> {
    if paths.len() < 9 {
        return None;
    }
    let owners = objects
        .iter()
        .filter(|p| owner(p.k))
        .map(|p| p.b)
        .collect::<Vec<_>>();
    let labels = objects
        .iter()
        .filter(|p| {
            matches!(p.k, "text" | "paragraph_title")
                && (1..=12).contains(&p.t.trim_matches(ucd::is_space).chars().count())
                && width(p.b) <= 0.16
                && depth(p.b) <= 0.035
                && !owners.iter().any(|&q| geo::overlap(p.b, q, false) >= 0.5)
        })
        .map(|p| p.b)
        .collect::<Vec<_>>();
    if labels.len() < 4 {
        return None;
    }
    let [w, h] = size;
    let mut strokes = vec![];
    for p in paths {
        if p.segment_count != 2
            || !p.stroke_visible
            || p.fill_visible
            || !p.rectangle_bboxes.is_empty()
        {
            continue;
        }
        let [x, y, r, t] = p.bbox;
        if !(0.006 * w..=0.045 * w).contains(&(r - x))
            || !(0.35 * (r - x)..=2. * (r - x)).contains(&(t - y))
        {
            continue;
        }
        let b = [x / w, y / h, r / w, t / h];
        if !owners.iter().any(|&a| geo::overlap(b, a, false) >= 0.25) {
            strokes.push(b)
        }
    }
    strokes.sort_by(box_order);
    strokes.dedup();
    let mut chains = Vec::<(Box4, usize)>::new();
    for b in strokes {
        if let Some((a, n)) = chains.iter_mut().find(|(a, _)| {
            (b[0] - a[2]).abs() <= 0.2 * width(b)
                && (b[1] - a[1]).abs().max((b[3] - a[3]).abs()) <= 0.25 * depth(b)
        }) {
            a[2] = b[2];
            *n += 1
        } else {
            chains.push((b, 1))
        }
    }
    let mut labelled = vec![];
    for (b, n) in chains {
        if n < 3 {
            continue;
        }
        let ids = labels
            .iter()
            .enumerate()
            .filter(|(_, l)| {
                (b[1] - l[3]).max(l[1] - b[3]) <= 0.5 * depth(b)
                    && gap(b, **l) <= 4.5 * width(b) / n as f64
            })
            .map(|v| v.0)
            .collect::<Vec<_>>();
        if !ids.is_empty() {
            labelled.push((b[1], ids))
        }
    }
    for (top, _) in &labelled {
        let local = labelled
            .iter()
            .filter(|(y, _)| *top <= *y && *y <= top + 0.12);
        let n = local.clone().count();
        if n >= 3 && local.flat_map(|v| &v.1).collect::<HashSet<_>>().len() >= 4 {
            return Some(format!(
                "同一局部区域有 {n} 组未归入图或公式的斜线链，与多个独立短标签交错，起点 y={top:0.3}"
            ));
        }
    }
    None
}
