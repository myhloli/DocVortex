//! 多行文字容器中的独立块必须落在实际行框或正文列道内。孤立的标点和边缘注号单独处理。
use super::*;
use unicode_normalization::UnicodeNormalization;
/// 旋转到段落自身的阅读方向，使用模型归一化坐标。
fn local(b: Box4, angle: i32) -> Box4 {
    geo::rotate(b, [1., 1.], angle)
}
/// 相同排的多个标签不应被算为独立的正文行。
fn row_count(lines: &mut [Box4]) -> usize {
    lines.sort_by(|&a, &b| mid(a).total_cmp(&mid(b)));
    let mut bands = 0;
    let (mut y, mut h) = (0., 0.);
    for &b in lines.iter() {
        if bands > 0 && mid(b) - y <= 0.5 * depth(b).max(h) {
            h = depth(b).max(h)
        } else {
            bands += 1;
            y = mid(b);
            h = depth(b)
        }
    }
    bands
}
/// 以正文对齐后的左右端点确定可容纳短块的横向范围。
fn corridor(b: Box4, lines: &[Box4], partial: bool) -> bool {
    if lines.iter().any(|&l| geo::overlap(b, l, false) >= 0.5) {
        return true;
    }
    let x = geo::center(b)[0];
    let trim = usize::from(partial).max((lines.len() - 1) / 10);
    lines.iter().filter(|l| l[0] <= x).count() > trim
        && lines.iter().filter(|l| l[2] >= x).count() > trim
}
/// 有效子项只考虑段落、列表、小标题和展示式。
fn member(p: &Block) -> bool {
    p.valid
        && matches!(
            p.collision(),
            "text" | "list" | "paragraph_title" | "equation"
        )
}
/// 排除微小标点或孤立的行端碎片；遇到数学符号和邻近的小块仍保留证据。
fn noise(child: &Block, parent: &Block, lines: &[Box4], area: f64, bs: &[Block]) -> bool {
    if geo::area(child.b) >= 0.012 * area {
        return false;
    }
    if child.k == "equation" {
        return depth(child.b) < 0.01;
    }
    let t = child.trimmed();
    if t.is_empty()
        || t.chars().count() > 2
        || t.nfkc().any(|c| "()[]{}=+-−×÷/∑∫∂√<>≤≥≈≠±∗·".contains(c))
    {
        return false;
    }
    if t.chars()
        .all(|c| ucd::category(c).starts_with(['P', 'M']) || ucd::category(c) == "Sk")
    {
        return true;
    }
    if t.chars()
        .any(|c| ucd::category(c).starts_with('C') || ucd::category(c) == "Sm")
    {
        return false;
    }
    let b = local(child.b, parent.a);
    let mut band = lines.iter().copied().filter(|l| b[1] < l[3] && b[3] > l[1]);
    let Some(row) = band.next() else { return false };
    if band.next().is_some() {
        return false;
    }
    let em = median(lines.iter().copied().map(depth).collect());
    if ![row, local(parent.b, parent.a)]
        .iter()
        .any(|l| (b[0] - l[0]).abs().min((b[2] - l[2]).abs()) <= em)
    {
        return false;
    }
    !bs.iter().any(|p| {
        if p.i == child.i || p.i == parent.i || !member(p) || geo::area(p.b) > 0.1 * area {
            return false;
        }
        let q = local(p.b, parent.a);
        gap(b, q) <= 2. * em && (q[1] - b[3]).max(b[1] - q[3]) <= em
    })
}
/// 按严重程度合并每个容器，同类细小碎片只取最重的一组。
pub(super) fn nested(bs: &[Block]) -> Option<Risk> {
    let mut total = 0;
    let mut regions = vec![];
    let mut sliver = None::<Risk>;
    for p in bs
        .iter()
        .filter(|p| p.valid && prose(p.collision()) && p.lines.len() >= 3)
    {
        let area = geo::area(p.b);
        let mut lines = p.lines.iter().map(|&l| local(l, p.a)).collect::<Vec<_>>();
        let rows = row_count(&mut lines);
        if rows < 3 {
            continue;
        }
        let mut n = 0;
        let mut points = 0;
        let mut slivers = true;
        let mut last = None;
        for q in bs
            .iter()
            .filter(|q| q.i != p.i && member(q) && geo::area(q.b) <= 0.4 * area)
        {
            let f = geo::overlap(q.b, p.b, false);
            if f < if matches!(q.k, "equation" | "paragraph_title") {
                0.55
            } else {
                0.8
            } {
                continue;
            }
            let b = local(q.b, p.a);
            if !corridor(b, &lines, f < 0.8) || noise(q, p, &lines, area, bs) {
                continue;
            }
            n += 1;
            last = Some((q.k, b));
            let scale = geo::area(q.b) / area;
            if q.k == "equation" || scale >= 0.1 {
                points += 15;
                slivers = false
            } else if scale < 0.025 && (1..=6).contains(&q.trimmed().chars().count()) {
                points += if lines.iter().any(|&l| geo::overlap(b, l, false) >= 0.5) {
                    8
                } else {
                    4
                };
            } else {
                points += 8;
                slivers = false
            }
        }
        let Some((k, b)) = last else { continue };
        if n == 1 && points == 15 {
            let display = k == "equation" && width(b) >= 0.25 && (rows >= 7 || area >= 0.2);
            if !display && geo::area(b) <= 0.12 * area && depth(b) <= 0.04 {
                points = 9
            }
        }
        let detail = format!("{n} 个独立块，区域 {}", p.original_box());
        if slivers {
            if sliver.as_ref().is_none_or(|r| points > r.0) {
                sliver = Some((points, detail))
            }
        } else {
            total += points;
            regions.push(detail)
        }
    }
    if let Some((points, detail)) = sliver
        && points > total
    {
        total = points;
        regions = vec![detail]
    }
    (total > 0).then(|| {
        (
            60.min(total),
            format!("多行正文框异常包含 {}", regions.join("；")),
        )
    })
}
