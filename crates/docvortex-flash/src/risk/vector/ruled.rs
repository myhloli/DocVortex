//! 用长轨道验证列名、数据行和上下延续的同宽表格，包含旋转页面。
use super::*;
type Rail = [f64; 3];
type Row = (f64, f64, HashSet<usize>);
/// 表头需要独立且不重叠的列名，下方至少三行反复落入四个相同的列位。
fn below(
    cells: &[(Box4, &str)],
    upper: Rail,
    lower: f64,
    barriers: &[Box4],
) -> Option<(Box4, usize, usize)> {
    let [left, top, right] = upper;
    let band = lower - top;
    let w = right - left;
    let mut local = cells
        .iter()
        .copied()
        .filter(|&(b, _)| {
            left - 1. <= b[0] && b[2] <= right + 1. && b[1] >= top - 1. && width(b) < 0.45 * w
        })
        .collect::<Vec<_>>();
    local.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
    let mut heading = local
        .iter()
        .filter(|(b, _)| b[3] <= lower + 1. && b[1] < lower - 1.);
    let first = heading.next()?.0;
    let heads = local
        .iter()
        .filter(|(b, _)| {
            b[3] <= lower + 1.
                && b[1] < lower - 1.
                && (b[1] - first[1]).abs() <= 0.45 * depth(first)
        })
        .collect::<Vec<_>>();
    if heads.len() < 4
        || heads
            .iter()
            .filter(|(_, s)| s.chars().filter(|&c| ucd::is_alpha(c)).take(2).count() == 2)
            .count()
            < 2
    {
        return None;
    }
    let mut fields = heads.iter().map(|s| s.0).collect::<Vec<_>>();
    fields.sort_by(box_order);
    if fields.last()?[2] - fields[0][0] < 0.65 * w
        || fields.array_windows::<2>().any(|[a, b]| a[2] >= b[0])
    {
        return None;
    }
    let separators = fields
        .array_windows::<2>()
        .map(|[a, b]| (a[2] + b[0]) / 2.)
        .collect::<Vec<_>>();
    let stop = barriers
        .iter()
        .filter(|b| b[1] > lower && right.min(b[2]) - left.max(b[0]) > 0.55 * w)
        .map(|b| b[1])
        .fold(f64::INFINITY, f64::min);
    let mut rows = Vec::<Row>::new();
    for (b, _) in local {
        let y = b[1];
        if y < lower - 1. {
            continue;
        }
        if y >= stop
            || rows
                .last()
                .map_or(y - lower > band, |r| y - r.1 > 3. * band)
        {
            break;
        }
        let col = separators.partition_point(|&x| x <= geo::center(b)[0]);
        if col > 0 && b[0] < separators[col - 1] - 1.
            || col < separators.len() && b[2] > separators[col] + 1.
        {
            continue;
        }
        if let Some(r) = rows.last_mut()
            && y - r.0 <= 4f64.min(0.3 * band)
        {
            r.1 = r.1.max(b[3]);
            r.2.insert(col);
        } else {
            rows.push((y, b[3], HashSet::from([col])))
        }
    }
    rows.retain(|r| r.2.len() >= 4);
    for (i, (start, _, tracks)) in rows.iter().enumerate() {
        let mut common = tracks.clone();
        let mut matched = 1;
        for (_, end, cols) in &rows[i + 1..] {
            let shared = common.intersection(cols).copied().collect::<HashSet<_>>();
            if shared.len() < 4 {
                continue;
            }
            common = shared;
            matched += 1;
            if matched >= 3 && end - start >= 2. * band {
                return Some(([left, top, right, *end], common.len(), matched));
            }
        }
    }
    None
}
/// 把各阅读方向的表头轨道转正，已有容器和跨栏长行限制向下搜索范围。
pub(super) fn fragmented(
    objects: &[Object],
    size: Size,
    lines: &[PdfDrawingLine],
    reader: &dyn Evidence,
) -> Option<String> {
    if lines.len() < 2 || objects.len() < 16 {
        return None;
    }
    let containers = objects
        .iter()
        .filter(|p| matches!(p.k, "table" | "image" | "chart" | "code" | "algorithm"))
        .map(|p| p.b)
        .collect::<Vec<_>>();
    let mut groups = IndexMap::<i32, Vec<_>>::new();
    for p in objects.iter().filter(|p| {
        matches!(p.k, "text" | "paragraph_title" | "doc_title")
            && !p.t.trim_matches(ucd::is_space).is_empty()
            && matches!(p.a, 0 | 90 | 180 | 270)
    }) {
        groups.entry(p.a).or_default().push(p);
    }
    for (angle, items) in groups {
        if items.len() < 16 {
            continue;
        }
        let turn = matches!(angle, 90 | 270);
        let [w, h] = if turn { [size[1], size[0]] } else { size };
        let mut rails = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| (l.orientation == Orientation::Vertical) == turn)
            .map(|(i, l)| (i, geo::rotate(l.bbox, size, angle)))
            .filter(|&(_, b)| width(b) >= 0.25 * w)
            .map(|(i, b)| ([b[0], mid(b), b[2]], i))
            .collect::<Vec<_>>();
        if rails.len() < 2 {
            continue;
        }
        let upright = |b| geo::rotate(absolute(b, size), size, angle);
        let cells = items
            .iter()
            .filter(|p| {
                !containers
                    .iter()
                    .any(|&c| geo::overlap(p.b, c, false) >= 0.75)
            })
            .map(|p| (upright(p.b), p.t.as_ref()))
            .collect::<Vec<_>>();
        if cells.len() < 16 {
            continue;
        }
        let barriers = containers
            .iter()
            .copied()
            .map(upright)
            .chain(cells.iter().map(|c| c.0))
            .collect::<Vec<_>>();
        rails.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
        for (i, &(a, line_id)) in rails.iter().enumerate() {
            for (b, _) in rails[i + 1..]
                .iter()
                .take_while(|(b, _)| b[1] - a[1] <= 0.09 * h)
            {
                if b[1] - a[1] < 4. || (b[0] - a[0]).abs().max((b[2] - a[2]).abs()) > 0.012 * w {
                    continue;
                }
                if let Some((bounds, n, rows)) = below(&cells, a, b[1], &barriers) {
                    return Some(format!(
                        "表头两条平行边线之间有独立列名，其下 {rows} 行共享的 {n} 个文字列反复拆散，阅读方向 {angle}°，区域 {} pt",
                        reader.vector_region(
                            geo::inverse(bounds, size, angle).map(|v| round(v, 1)),
                            Some((line_id, usize::from(turn)))
                        )
                    ));
                }
            }
        }
    }
    None
}

/// 沿表格边缘逐轨找成组金额，遇到跨栏内容、独立容器或没有文字的宽行立即截断。
fn detached(
    objects: &[Object],
    left: f64,
    right: f64,
    boundary: f64,
    rails: &[f64],
    up: bool,
) -> Option<(usize, usize, f64)> {
    let w = right - left;
    let mut stop = *rails.last()?;
    let mut cells = vec![];
    let mut ink = vec![];
    for p in objects {
        let [x, top, end, bottom] = p.b;
        let (y, base) = if up { (-bottom, -top) } else { (top, bottom) };
        if base <= boundary || y >= stop || end <= left || x >= right {
            continue;
        }
        if matches!(
            p.k,
            "table" | "image" | "chart" | "caption" | "code" | "algorithm"
        ) || matches!(p.k, "text" | "paragraph_title" | "doc_title")
            && (end - x > 0.55 * w || annotations::strong(&p.t))
        {
            stop = stop.min(y);
            continue;
        }
        let center = (y + base) / 2.;
        let text = p.t.trim_matches(ucd::is_space);
        if (left..=right).contains(&((x + end) / 2.)) && !text.is_empty() {
            ink.push(center)
        }
        if matches!(p.k, "text" | "paragraph_title")
            && p.a == 0
            && left <= x
            && end <= right
            && end - x <= 0.2 * w
            && base - y <= 0.035
            && tables::amount(text)
        {
            cells.push((center, base - y, end));
        }
    }
    if cells.len() < 12 {
        return None;
    }
    for (above, &below) in std::iter::once(boundary)
        .chain(rails.iter().copied())
        .zip(rails)
    {
        if below - above > 0.026 && !ink.iter().any(|y| (above..=below).contains(y)) {
            stop = stop.min(above);
            break;
        }
    }
    let mut rows = Vec::<(f64, f64, Vec<f64>)>::new();
    cells.sort_by(|a, b| a.partial_cmp(b).unwrap());
    for (y, h, x) in cells {
        if y >= stop {
            break;
        }
        if rows.last().is_none_or(|r| y - r.0 > 0.4 * h.min(r.1)) {
            rows.push((y, h, vec![]))
        }
        rows.last_mut().unwrap().2.push(x);
    }
    rows.retain(|r| r.2.len() >= 3);
    for row in &mut rows {
        row.2.sort_by(f64::total_cmp)
    }
    for (i, (first, _, edges)) in rows.iter().enumerate() {
        if first - boundary > 0.1 {
            break;
        }
        let mut tracks = vec![];
        for &edge in edges {
            if tracks.last().is_none_or(|&t| edge - t > 0.024 * w) {
                tracks.push(edge)
            }
        }
        let mut matched = 1;
        for (y, _, edges) in &rows[i + 1..] {
            let shared = tracks
                .iter()
                .copied()
                .filter(|&x| edges.iter().any(|&e| (x - e).abs() <= 0.012 * w))
                .collect::<Vec<_>>();
            if shared.len() < 3 || shared[shared.len() - 1] - shared[0] < 0.3 * w {
                continue;
            }
            matched += 1;
            tracks = shared;
            if matched >= 4
                && rails.partition_point(|r| r <= y) > rails.partition_point(|r| r <= first)
            {
                return Some((matched, tracks.len(), *y));
            }
        }
    }
    None
}
/// 在原表上沿和下沿向外寻找同宽横线及其间的独立金额行。
pub(super) fn partial(objects: &[Object], size: Size, lines: &[PdfDrawingLine]) -> Option<String> {
    if objects.len() < 13 || lines.len() < 4 {
        return None;
    }
    let [w, h] = size;
    for p in objects
        .iter()
        .filter(|p| p.k == "table" && p.a == 0 && width(p.b) >= 0.25)
    {
        let [x, y, r, t] = p.b;
        let tolerance = 0.008 * (r - x);
        let mut rails = lines
            .iter()
            .filter(|l| {
                l.orientation == Orientation::Horizontal
                    && (l.bbox[0] / w - x).abs().max((l.bbox[2] / w - r).abs()) <= tolerance
            })
            .map(|l| (l.bbox[1] + l.bbox[3]) / (2. * h))
            .collect::<Vec<_>>();
        rails.sort_by(f64::total_cmp);
        rails.dedup();
        if rails.len() < 4 {
            continue;
        }
        for up in [false, true] {
            let (inner, edge) = if up { (-t, -y) } else { (y, t) };
            if up {
                rails.reverse();
                for level in &mut rails {
                    *level = -*level;
                }
            }
            if !rails
                .iter()
                .any(|&v| inner - 0.003 <= v && v < edge - 0.008)
                || !rails.iter().any(|&v| (v - edge).abs() <= 0.003)
            {
                continue;
            }
            let mut outside = vec![];
            for &v in rails.iter().skip_while(|&&v| v <= edge + 0.003) {
                if v - outside.last().copied().unwrap_or(edge) > 0.08 {
                    break;
                }
                outside.push(v);
            }
            if outside.len() >= 2
                && let Some((rows, cols, last)) = detached(objects, x, r, edge, &outside, up)
            {
                let (side, physical) = if up {
                    ("表顶", -last)
                } else {
                    ("表底", last)
                };
                return Some(format!(
                    "同宽横线延续至{side}外，{rows} 行各有 {cols} 个同列数值被拆成独立块，原生表框 {}，延至 y={physical:0.3}",
                    tuple(p.b)
                ));
            }
        }
    }
    None
}
