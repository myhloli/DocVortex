//! 缺失表格容器必须同时有网格交点和实际文字证据，矩形边和独立笔画分开检查。
use super::*;
use indexmap::IndexMap;
use std::collections::BTreeSet;
type Rule = (i64, f64, f64);
/// 收敛到整数点轨道，组内仅合并小间隔或重叠的端点。
fn continuous(parts: &[Rule]) -> Vec<Rule> {
    let mut tracks = BTreeMap::<i64, Vec<Size>>::new();
    for &(pos, a, b) in parts {
        tracks.entry(pos).or_default().push([a, b])
    }
    let mut result = vec![];
    for (pos, mut intervals) in tracks {
        intervals.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let [mut start, mut end] = intervals[0];
        for &[a, b] in &intervals[1..] {
            if a > end + 1.5 {
                result.push((pos, start, end));
                start = a;
                end = b
            } else {
                end = end.max(b)
            }
        }
        result.push((pos, start, end));
    }
    result
}
/// 以归一化容器覆盖率排除已有表格和图像，再按点坐标把各文字块投到真实行列。
fn populated(bs: &[Block], size: Size, xs: &[i64], ys: &[i64]) -> bool {
    let [w, h] = size;
    let region = [
        xs[0] as f64 / w,
        ys[0] as f64 / h,
        *xs.last().unwrap() as f64 / w,
        *ys.last().unwrap() as f64 / h,
    ];
    let mut rows = HashSet::new();
    let mut cols = HashSet::new();
    let mut n = 0;
    for p in bs.iter().filter(|p| p.valid) {
        if matches!(p.k, "table" | "image" | "chart")
            && geo::overlap(region, p.b, false) >= if p.k == "table" { 0.5 } else { 0.6 }
        {
            return false;
        }
        let nonempty = match p.get("content") {
            Value::String(s) => !s.is_empty(),
            Value::Array(v) => !v.is_empty(),
            Value::Null => false,
            _ => true,
        };
        if !matches!(p.k, "text" | "paragraph_title")
            || !nonempty
            || geo::overlap(p.b, region, false) < 0.75
        {
            continue;
        }
        n += 1;
        let b = absolute(p.b, size);
        let [x, y] = geo::center(b);
        let col = xs.partition_point(|&v| v as f64 <= x);
        let row = ys.partition_point(|&v| v as f64 <= y);
        if col > 0
            && row > 0
            && col < xs.len()
            && row < ys.len()
            && b[0] >= xs[col - 1] as f64 - 2.
            && b[2] <= xs[col] as f64 + 2.
        {
            rows.insert(row);
            cols.insert(col);
        }
    }
    n >= 5 || (cols.len() >= 2 && rows.len() >= 2)
}
/// 由纵向轨道限定候选带，横线端点至少跨越两列，允许多层表头共享部分横线。
fn band(
    bs: &[Block],
    size: Size,
    horizontal: &[Rule],
    vertical: &[Rule],
    rectangles: bool,
) -> Option<String> {
    let horizontal = continuous(horizontal);
    let vertical = continuous(vertical);
    let h = if rectangles { 4. } else { 0.1 * size[1] };
    let w = if rectangles { 4. } else { 0.3 * size[0] };
    let mut bands = vertical
        .iter()
        .filter(|(_, a, b)| b - a >= h)
        .map(|&(_, a, b)| [a, b])
        .collect::<Vec<_>>();
    bands.sort_by(|a, b| a.partial_cmp(b).unwrap());
    bands.dedup();
    for [top, bottom] in bands {
        let mut tracks = vertical
            .iter()
            .filter(|&&(_, a, b)| a <= top + 2. && b >= bottom - 2.)
            .map(|v| v.0)
            .collect::<Vec<_>>();
        tracks.dedup();
        if tracks.len() < 3 {
            continue;
        }
        let mut levels = IndexMap::<&[i64], Vec<i64>>::new();
        for &(y, a, b) in &horizontal {
            if !(top - 2.0..=bottom + 2.).contains(&(y as f64)) || b - a < w - 2. {
                continue;
            }
            let start = tracks.partition_point(|&x| (x as f64) < a - 2.);
            let end = tracks.partition_point(|&x| x as f64 <= b + 2.);
            if end >= start + 3 {
                levels.entry(&tracks[start..end]).or_default().push(y);
            }
        }
        for &xs in levels.keys() {
            let ys = levels
                .iter()
                .filter(|(other, _)| other[0] <= xs[0] && other.last() >= xs.last())
                .flat_map(|(_, v)| v.iter().copied())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>();
            if ys.len() >= 4
                && (*ys.last().unwrap() - ys[0]) as f64 >= h
                && populated(bs, size, xs, &ys)
            {
                return Some(format!(
                    "源页 {} 行 × {} 列网格有独立文字却没有表格容器，区域 ({}, {}, {}, {}) pt",
                    ys.len() - 1,
                    xs.len() - 1,
                    xs[0],
                    ys[0],
                    xs.last().unwrap(),
                    ys.last().unwrap()
                ));
            }
        }
    }
    None
}
/// 长格线和独立单元格矩形使用不同的最小尺寸阈值。
pub(super) fn unowned(bs: &[Block], size: Size, g: &Vectors) -> Option<String> {
    let mut h = vec![];
    let mut v = vec![];
    for l in &g.drawing_lines {
        let [x, y, r, b] = l.bbox;
        match l.orientation {
            Orientation::Horizontal => h.push((mid(l.bbox).round_ties_even() as i64, x, r)),
            Orientation::Vertical => {
                v.push((geo::center(l.bbox)[0].round_ties_even() as i64, y, b))
            }
        }
    }
    if h.len() >= 4
        && v.len() >= 3
        && let Some(s) = band(bs, size, &h, &v, false)
    {
        return Some(s);
    }
    let mut rects = g
        .path_infos
        .iter()
        .filter(|p| p.stroke_visible)
        .flat_map(|p| p.rectangle_bboxes.iter().copied())
        .filter(|&b| width(b) > 2. && depth(b) > 2.)
        .collect::<Vec<_>>();
    rects.sort_by(box_order);
    rects.dedup();
    if rects.len() < 6 {
        return None;
    }
    h.clear();
    v.clear();
    for [x, y, r, b] in rects {
        h.extend([y, b].map(|q| (q.round_ties_even() as i64, x, r)));
        v.extend([x, r].map(|q| (q.round_ties_even() as i64, y, b)));
    }
    band(bs, size, &h, &v, true)
}
