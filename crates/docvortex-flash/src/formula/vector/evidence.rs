//! 路径相对位置、文字上下文与跨页重复性共同决定公式和装饰图的归属。
use super::*;
/// 上下标要么紧邻较高的主体，要么在同一横坐标上分居文字基线的上下。
fn scripts(a: Box4, b: Box4, em: f64) -> bool {
    let d = (cy(a) - cy(b)).abs();
    height(a) >= 1.4 * height(b) && d >= 0.1 * em && (-0.2 * em..=0.5 * em).contains(&(b[0] - a[2]))
        || height(a).min(height(b)) >= 0.3 * em
            && height(a).max(height(b)) <= 0.6 * em
            && (a[0] - b[0]).abs() <= 0.15 * em
            && d >= 0.5 * em
}
/// 只接受有自然语言上下文的行内轮廓式。保留左右文本索引用于后续正文合并。
pub(super) fn inline(c: &Component, lane: &Lane, em: f64, fixed: &[Box4]) -> BTreeSet<i64> {
    let b = c.b;
    let w = width(b);
    let span = lane.right - lane.left;
    if !(0.45 * em..=1.6 * em).contains(&height(b))
        || w > 0.45 * span
        || fixed.iter().any(|&r| overlap(b, r, true) >= 0.1)
        || c.paths.iter().any(|p| {
            p.fill_rgba.is_some_and(|color| {
                color[..3].iter().max().unwrap() - color[..3].iter().min().unwrap() > 20
            })
        })
    {
        return BTreeSet::new();
    }
    let paths = c
        .paths
        .iter()
        .filter(|p| p.segment_count >= 20)
        .collect::<Vec<_>>();
    if !(paths.len() >= 8 && w >= 3. * em
        || paths.len() >= 2
            && w <= 2. * em
            && paths.iter().enumerate().any(|(i, p)| {
                paths
                    .iter()
                    .enumerate()
                    .any(|(j, r)| i != j && scripts(p.bbox, r.bbox, em))
            }))
    {
        return BTreeSet::new();
    }
    let neighbors = lane
        .rows
        .iter()
        .filter(|r| {
            r.line.angle == 0
                && r.line.semantic_type.is_none()
                && !r.line.caption_start
                && r.line.font_signature.is_some()
                && (0.85..=1.15).contains(&(r.h / em))
                && axis_overlap(r.b, b, 1, true) >= 0.5
                && overlap(r.b, b, true) < 0.1
        })
        .collect::<Vec<_>>();
    let left = neighbors
        .iter()
        .filter(|r| (0.0..=0.8 * em).contains(&(b[0] - r.b[2])))
        .collect::<Vec<_>>();
    let right = neighbors
        .iter()
        .filter(|r| (0.0..=0.8 * em).contains(&(r.b[0] - b[2])))
        .collect::<Vec<_>>();
    if left.len() > 1
        || right.len() > 1
        || left.is_empty()
            && (right.is_empty()
                || !right[0]
                    .line
                    .text
                    .trim_start_matches(ucd::is_space)
                    .starts_with([',', '.', ';', ':', ')'])
                || neighbors.iter().any(|r| r.b[2] < b[0]))
        || right.is_empty()
            && (left.is_empty() || width(left[0].b) < 0.65 * span || b[2] < lane.right - em)
    {
        return BTreeSet::new();
    }
    if left
        .iter()
        .chain(&right)
        .map(|r| re!(r"\b[A-Za-z]{2,}\b").find_iter(&r.line.text).count())
        .sum::<usize>()
        < 4
    {
        return BTreeSet::new();
    }
    left.iter()
        .chain(&right)
        .map(|r| r.line.source_index)
        .collect()
}
/// 靠近编号、独立数学运算符，或分数横线上下均有轮廓时，不把它归为装饰。
pub(super) fn math(paths: &[&PdfPathInfo], b: Box4, rows: &[Row], em: f64) -> bool {
    if rows.iter().any(|r| {
        distance(r.b, b) <= 2. * em
            && (marker(&r.line.text).is_some()
                || operator(&r.line.text) && !roles::prose(&r.line.text, 3))
    }) {
        return true;
    }
    for rule in paths
        .iter()
        .map(|p| p.bbox)
        .filter(|&r| height(r) <= 0.2 * em && width(r) >= 0.4 * em)
    {
        let mut upper = false;
        let mut lower = false;
        for p in paths {
            let r = p.bbox;
            if (cx(r) - cx(rule)).abs() > 0.25 * width(rule) {
                continue;
            }
            upper |= (0.0..=em).contains(&(rule[1] - r[3]));
            lower |= (0.0..=em).contains(&(r[1] - rule[3]));
            if upper && lower {
                return true;
            }
        }
    }
    false
}
/// 对齐的两三行字标或多尺度交叠的图案是装饰物证据。
pub(super) fn decoration(paths: &[&PdfPathInfo]) -> bool {
    let mut heights = paths
        .iter()
        .map(|p| height(p.bbox))
        .filter(|&h| h > 0.)
        .collect::<Vec<_>>();
    let n = heights.len();
    if n < 5 {
        return false;
    }
    heights.sort_by(f64::total_cmp);
    let em = median(heights.clone());
    let mut ys = paths.iter().map(|p| cy(p.bbox)).collect::<Vec<_>>();
    ys.sort_by(f64::total_cmp);
    let mut rows: Vec<Vec<f64>> = vec![];
    for y in ys {
        if let Some(v) = rows
            .last_mut()
            .filter(|r| (y - median(r.to_vec())).abs() <= 0.2 * em)
        {
            v.push(y)
        } else {
            rows.push(vec![y])
        }
    }
    if (2..=3).contains(&rows.len())
        && rows.iter().all(|r| r.len() >= 4)
        && heights[n - 1] <= 1.5 * heights[0]
    {
        return true;
    }
    let large = heights[3 * n / 4];
    if large < 2. * heights[n / 4] {
        return false;
    }
    let bases = paths
        .iter()
        .filter(|p| height(p.bbox) >= large)
        .map(|p| p.bbox[3])
        .collect::<Vec<_>>();
    if bases.len() >= 3
        && bases.iter().copied().reduce(f64::max).unwrap()
            - bases.iter().copied().reduce(f64::min).unwrap()
            >= 0.6 * large
    {
        return true;
    }
    let mut count = 0;
    for (i, p) in paths.iter().enumerate() {
        for q in &paths[i + 1..] {
            if overlap(p.bbox, q.bbox, true) >= 0.25 {
                count += 1;
                if count >= 2 {
                    return true;
                }
            }
        }
    }
    false
}
/// 以归一化相对位置和路径绘制属性生成与绘制顺序无关的跨页形状签名。
pub(crate) fn signature(paths: &[&PdfPathInfo], b: Box4) -> Value {
    let w = width(b).max(0.1);
    let h = height(b).max(0.1);
    let mut rows = paths
        .iter()
        .map(|p| {
            let r = p.bbox;
            (
                p.segment_count,
                p.fill_visible,
                p.stroke_visible,
                round((r[0] - b[0]) / w, 2),
                round((r[1] - b[1]) / h, 2),
                round((r[2] - b[0]) / w, 2),
                round((r[3] - b[1]) / h, 2),
            )
        })
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| a.partial_cmp(b).unwrap());
    json!(rows)
}
