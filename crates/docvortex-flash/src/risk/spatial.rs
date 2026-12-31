//! 行内切分位置异常。跨行反复对齐的断点通常来自真正的表格列，需要剔除。
use super::*;
#[derive(PartialEq, PartialOrd)]
struct Piece {
    y: f64,
    h: f64,
    b: Box4,
    advance: f64,
    text: String,
}
struct Line {
    b: Box4,
    cuts: Vec<f64>,
    advance: f64,
}
/// 三个以上相邻文字片组成一条候选行，限制数字和符号的占比。
fn push(lines: &mut Vec<Line>, row: &[Piece]) {
    if row.len() < 3 {
        return;
    }
    let mut n = 0;
    let mut letters = 0;
    for c in row.iter().flat_map(|p| p.text.chars()) {
        n += 1;
        letters += usize::from(ucd::is_alpha(c))
    }
    if letters < 16 || (letters as f64) < 0.65 * n as f64 {
        return;
    }
    lines.push(Line {
        b: union(row.iter().map(|p| p.b)).unwrap(),
        cuts: row[1..].iter().map(|p| p.b[0]).collect(),
        advance: median(row.iter().map(|p| p.advance).collect()),
    })
}
/// 按字宽和行高连接同一基线附近的碎片，跨行文字和容器内部不参与。
fn split(bs: &[Block]) -> Vec<Line> {
    let owners = bs
        .iter()
        .filter(|p| p.valid && matches!(p.k, "table" | "image" | "chart" | "code" | "algorithm"))
        .map(|p| p.b)
        .collect::<Vec<_>>();
    let mut cells = Vec::new();
    for p in bs
        .iter()
        .filter(|p| p.upright() && matches!(p.k, "text" | "paragraph_title"))
    {
        let b = p.b;
        let h = depth(b);
        if h > 0.06 || owners.iter().any(|&q| geo::overlap(b, q, false) >= 0.8) {
            continue;
        }
        if p.lines.len() > 1 {
            let ys = p.lines.iter().copied().map(mid);
            if ys.clone().fold(f64::NEG_INFINITY, f64::max) - ys.fold(f64::INFINITY, f64::min)
                > 0.5 * h
            {
                continue;
            }
        }
        let text = p.plain();
        let t = text.trim_matches(ucd::is_space);
        if t.chars().any(ucd::is_alpha) {
            cells.push(Piece {
                y: mid(b),
                h,
                b,
                advance: width(b) / (t.chars().count() as f64),
                text: t.to_owned(),
            })
        }
    }
    cells.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut lines = vec![];
    let mut rest = cells.as_mut_slice();
    while !rest.is_empty() {
        let first = &rest[0];
        let stop = rest
            .iter()
            .position(|p| p.y - first.y > 0.48 * p.h.max(first.h))
            .unwrap_or(rest.len());
        let (band, tail) = rest.split_at_mut(stop);
        rest = tail;
        band.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
        for row in band.chunk_by(|a, b| {
            let advance = a.advance.min(b.advance);
            a.h.min(b.h) >= 0.48 * a.h.max(b.h)
                && (-0.35 * advance..=1.5 * advance).contains(&(b.b[0] - a.b[2]))
        }) {
            push(&mut lines, row)
        }
    }
    lines.sort_by(|a, b| a.b[1].total_cmp(&b.b[1]));
    lines
}
/// 每个基线最多计四个非固定断点，需要至少两条同栏行共同触发。
pub(super) fn fragmentation(bs: &[Block]) -> Option<Risk> {
    if bs.len() < 6 {
        return None;
    }
    let lines = split(bs);
    let mut best = None::<Risk>;
    for (i, first) in lines.iter().enumerate() {
        let b = first.b;
        let (w, h) = (width(b), depth(b));
        let mut group = vec![first];
        for l in lines[i + 1..]
            .iter()
            .take_while(|l| l.b[1] - b[1] <= 10. * h)
        {
            let q = l.b;
            if q[1] - group.last().unwrap().b[1] >= 0.6 * h
                && (0.65 * h..=1.55 * h).contains(&depth(q))
                && w.min(width(q)) >= 0.4 * w.max(width(q))
                && x_overlap(b, q) >= 0.7
            {
                group.push(l)
            }
        }
        if group.len() < 2 {
            continue;
        }
        let (mut cuts, mut rows, mut bounds) = (0u32, 0, None);
        for &l in &group {
            let count = l
                .cuts
                .iter()
                .filter(|&&x| {
                    let aligned = group
                        .iter()
                        .filter(|&&q| {
                            if std::ptr::eq(l, q) {
                                return false;
                            }
                            let d = l.advance.min(q.advance);
                            let pos = q.cuts.partition_point(|&v| v < x - d);
                            q.cuts.get(pos).is_some_and(|&v| v <= x + d)
                        })
                        .count();
                    2 * aligned < group.len()
                })
                .take(4)
                .count();
            if count > 0 {
                rows += 1;
                cuts += count as u32;
                bounds = Some(bounds.map_or(l.b, |r| geo::union_pair(r, l.b)));
            }
        }
        let score = 60.min(3 * cuts);
        if rows >= 2 && best.as_ref().is_none_or(|v| score > v.0) {
            best = Some((
                score,
                format!(
                    "同栏 {rows} 行文字在词间距内被反复切开，计入 {cuts} 个非固定列位断点，区域 {}",
                    tuple(bounds.unwrap())
                ),
            ))
        }
    }
    best
}
