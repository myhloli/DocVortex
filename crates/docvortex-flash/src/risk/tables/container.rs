//! 以实际多列行、描边面板和表注判定大表框是否吞入了框外正文。
use super::*;
use physical::{Row, rows};
/// 四条长边同时落在容器边界附近才算完整的闭合外框。
fn closed(b: Box4, geometry: Option<&Vectors>) -> bool {
    let Some(g) = geometry else { return false };
    let d = width(b).min(depth(b)) * 0.025;
    let mut sides = [false; 4];
    for line in &g.drawing_lines {
        let i = usize::from(line.orientation == Orientation::Horizontal);
        let j = 1 - i;
        if geo::axis_overlap(line.bbox, b, j, false) >= 0.85 * (b[j + 2] - b[j]) {
            let mid = geo::center(line.bbox)[i];
            for k in [i, i + 2] {
                sides[k] |= (mid - b[k]).abs() <= d
            }
        }
    }
    sides.iter().all(|&v| v)
}
struct Outside<'a> {
    cells: usize,
    top: f64,
    bottom: f64,
    other: Vec<&'a Row>,
}
/// 至少两道稳定列缝限定表体，只有完整跨过两道列缝的外侧长行才是候选。
fn outside(rows: &[Row], w: f64) -> Option<Outside<'_>> {
    let cells = rows
        .iter()
        .filter(|r| r.parts.len() >= 3 && r.last()[2] - r.first()[0] >= 0.5 * w)
        .collect::<Vec<_>>();
    if cells.len() < 2 {
        return None;
    }
    let gutters = physical::gutters(&cells);
    if gutters.len() < 2 {
        return None;
    }
    let b = union(cells.iter().flat_map(|r| r.parts.iter().map(|v| v.b)))?;
    let other = rows
        .iter()
        .filter(|r| {
            let rect = r.first();
            r.parts.len() == 1
                && width(rect) >= 0.55 * w
                && (rect[3] < b[1] - r.em || rect[1] > b[3] + r.em)
                && gutters
                    .iter()
                    .filter(|[l, x]| rect[0] <= *l && rect[2] >= *x)
                    .take(2)
                    .count()
                    == 2
        })
        .collect::<Vec<_>>();
    (other.len() >= 3).then_some(Outside {
        cells: cells.len(),
        top: b[1],
        bottom: b[3],
        other,
    })
}
/// 两个独立描边面板之间存在向左伸出面板的实际长行。
fn separate(geometry: Option<&Vectors>, b: Box4, rows: &[Row]) -> bool {
    let Some(g) = geometry.filter(|_| !rows.is_empty()) else {
        return false;
    };
    let h = median(rows.iter().map(|r| r.em).collect());
    let frames = g
        .path_infos
        .iter()
        .flat_map(|p| &p.rectangle_bboxes)
        .copied()
        .filter(|&r| {
            b[0] - h <= r[0]
                && r[2] <= b[2] + h
                && b[1] - h <= r[1]
                && r[3] <= b[3] + h
                && width(r) >= 0.6 * width(b)
                && depth(r) >= 2. * h
                && g.path_infos
                    .iter()
                    .any(|p| p.stroke_visible && (0..4).all(|i| (p.bbox[i] - r[i]).abs() < 0.4 * h))
        })
        .collect::<Vec<_>>();
    frames.iter().any(|a| {
        frames.iter().any(|q| {
            q[1] - a[3] >= 2. * h
                && (q[0] - a[0]).abs() <= h
                && (q[2] - a[2]).abs() <= h
                && rows
                    .iter()
                    .filter(|r| {
                        a[3] < r.y
                            && r.y < q[1]
                            && r.first()[0] < a[0].min(q[0]) - h
                            && r.last()[2] > a[0].max(q[0]) + 3. * h
                    })
                    .take(2)
                    .count()
                    == 2
        })
    })
}
/// 只相信来源明确且有多个非空单元格的结构表。
fn authored(p: &Block) -> Vec<String> {
    let Some(html) = p
        .get("content")
        .as_str()
        .filter(|h| h.starts_with("<table"))
    else {
        return vec![];
    };
    if p.get("_pdf_structure")
        .as_object()
        .is_none_or(|v| v.is_empty())
    {
        return vec![];
    }
    let tree = Markup::parse_fragment(html);
    let cells = tree
        .descendants(ROOT)
        .filter(|&id| matches!(tree[id].name.as_str(), "th" | "td"))
        .map(|id| {
            tree.text(id, "", false)
                .split_whitespace()
                .collect::<String>()
        })
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>();
    if cells.len() >= 2 { cells } else { vec![] }
}
/// 保护带有独立上标注号且连续左对齐的表注。
fn note(p: &Block, rows: &[Row], lines: &[Line], b: Box4, end: f64) -> Option<Size> {
    if !regions::notes::CAPTION.is_match(
        p.get("content")
            .as_str()?
            .split('\n')
            .next()?
            .trim_matches(ucd::is_space),
    ) {
        return None;
    }
    let first = rows
        .iter()
        .find(|r| r.y > end && r.parts.len() == 1 && width(r.first()) >= 0.55 * width(b))?;
    let y = first.y;
    let x = first.first()[0];
    let h = first.em;
    for line in lines {
        let mut chars = line
            .spans
            .iter()
            .flat_map(|s| &s.chars)
            .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty());
        let Some(c) = chars.next() else { continue };
        let Some(origin) = c.origin else { continue };
        if chars.next().is_some() || c.text.chars().count() != 1 {
            continue;
        }
        let q = ink(c);
        if !(b[0] - h..=x + h).contains(&q[0])
            || (q[2] - x).abs() > h
            || !(0.2 * h..=h).contains(&(y - origin[1]))
            || depth(q) >= 0.8 * h
        {
            continue;
        }
        let mut last = y;
        for r in rows.iter().filter(|r| r.y > y) {
            if r.parts.len() != 1 || r.y - last > 1.8 * h.max(r.em) || (r.first()[0] - x).abs() > h
            {
                break;
            }
            last = r.y;
        }
        return Some([y, last]);
    }
    None
}
/// 若同侧至少两条宽值列的左缘与当前长行对齐，则仍视为表格列的续行。
fn continuation(row: &Row, rows: &[Row], w: f64, area: &Outside) -> bool {
    let x = row.first()[0];
    rows.iter()
        .filter(|q| {
            (if row.y < area.top {
                q.y < area.top
            } else {
                q.y > area.bottom
            }) && q.parts.len() >= 2
                && (q.last()[0] - x).abs() <= row.em
                && width(q.last()) >= 0.35 * w
                && q.parts[q.parts.len() - 2].b[2] + row.em < x
        })
        .take(2)
        .count()
        >= 2
}
/// 先用中心点做廉价筛查，再按真实基线复核；排除明确单元格、右栏续行和连续表注。
pub(in crate::risk) fn risk(
    bs: &[Block],
    size: Size,
    lines: &[Line],
    geometry: Option<&Vectors>,
) -> Option<Risk> {
    let mut best = None::<Risk>;
    for p in bs
        .iter()
        .filter(|p| p.k == "table" && p.upright() && geo::area(p.b) >= 0.08)
    {
        let b = absolute(p.b, size);
        let w = width(b);
        if closed(b, geometry) {
            continue;
        }
        let projected = rows(lines, b, false);
        let Some(suspect) = outside(&projected, w) else {
            continue;
        };
        let actual = rows(lines, b, true);
        let (count, detail) = if separate(geometry, b, &actual) {
            (
                suspect.other.len(),
                format!(
                    "同一表框跨过两个独立描边面板及其间的外部正文，区域 {}",
                    p.original_box()
                ),
            )
        } else {
            let Some(area) = outside(&actual, w) else {
                continue;
            };
            let authored = authored(p);
            let notes = note(p, &actual, lines, b, area.bottom);
            let n = area
                .other
                .iter()
                .filter(|r| {
                    !notes.is_some_and(|[a, b]| (a..=b).contains(&r.y))
                        && !authored.iter().any(|cell| cell.contains(&r.parts[0].text))
                        && !continuation(r, &actual, w, &area)
                })
                .count();
            if n < 3 {
                continue;
            }
            (
                n,
                format!(
                    "同一表框在 {} 条多列行限定区域之外还包含 {n} 条独立长行，区域 {}",
                    area.cells,
                    p.original_box()
                ),
            )
        };
        let points = 10 * count.min(6) as u32;
        if best.as_ref().is_none_or(|v| points > v.0) {
            best = Some((points, detail))
        }
    }
    best
}
