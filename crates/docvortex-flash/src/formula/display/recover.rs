//! 以分数线、等号和同一编号的完整成员清单复核第一次认领的公式。
use super::*;
/// 两条不同位置的分数线才构成并排分式证据。
fn multiple(bars: &[Box4]) -> bool {
    bars.iter().skip(1).any(|b| *b != bars[0])
}
/// 收集符合分母位置的横线，按行拆开无关片段，要求等号、足够多的成员及完整的上方支撑。
pub(super) fn chains(
    ls: &[Item],
    blocks: &mut Vec<Value>,
    used: &mut Claimed,
    rules: &[PdfDrawingLine],
    barriers: &[Box4],
    size: Size,
) -> Result<()> {
    if rules.is_empty() {
        return Ok(());
    }
    let rows = ls
        .iter()
        .enumerate()
        .filter(|(_, l)| l.angle == 0)
        .map(|(i, l)| ink_row(i, l, size))
        .collect::<Vec<_>>();
    let mut bars = vec![];
    for r in rows.iter().filter(|r| {
        !used.contains(&r.line.source_index)
            && re!(r"^(?:\d+|[a-zα-ω])$").is_match(r.line.text.trim_matches(ucd::is_space))
    }) {
        for rule in rules {
            let b = rule.bbox;
            if rule.orientation == Orientation::Horizontal
                && (0.35 * r.h..=4. * r.h).contains(&width(b))
                && (b[0]..=b[2]).contains(&cx(r.b))
                && (0.0..=r.h).contains(&(r.b[1] - b[3]))
            {
                bars.push((b, r.h))
            }
        }
    }
    for &(bar, h) in &bars {
        let y = cy(bar);
        let aligned = bars
            .iter()
            .filter(|(b, _)| (cy(*b) - y).abs() <= 0.4 * h)
            .map(|v| v.0)
            .collect::<Vec<_>>();
        if !multiple(&aligned) {
            continue;
        }
        let mut row = rows
            .iter()
            .copied()
            .filter(|r| {
                r.line.semantic_type.is_none()
                    && !used.contains(&r.line.source_index)
                    && (y - 1.6 * h..=y + 1.3 * h).contains(&cy(r.b))
                    && height(r.b) <= 3.5 * h
            })
            .collect::<Vec<_>>();
        row.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
        let mut parts = Vec::<Vec<Row>>::new();
        let mut right = f64::NEG_INFINITY;
        for r in row {
            if parts.is_empty() || r.b[0] > right + 2. * h {
                parts.push(vec![]);
                right = r.b[2]
            } else {
                right = right.max(r.b[2])
            }
            parts.last_mut().unwrap().push(r)
        }
        for ms in parts {
            let ids = ms.iter().map(|r| r.line.source_index).collect::<Claimed>();
            if ids.len() < 5 || !used.is_disjoint(&ids) {
                continue;
            }
            if ms.iter().any(|r| roles::prose(&r.line.text, 3))
                && re!(r"[.。▲A-Za-z]$")
                    .is_match(ms.last().unwrap().line.text.trim_end_matches(ucd::is_space))
            {
                continue;
            }
            let b = bounds(&ms);
            let local = aligned
                .iter()
                .copied()
                .filter(|a| b[0] - h <= a[0] && a[0] < a[2] && a[2] <= b[2] + h)
                .collect::<Vec<_>>();
            if !multiple(&local)
                || !ms.iter().any(|r| r.line.text.nfkc().any(|c| c == '='))
                || !local.iter().all(|&a| {
                    ms.iter()
                        .any(|r| r.b[1] < a[1] && geo::axis_overlap(r.b, a, 0, true) >= 0.45)
                })
            {
                continue;
            }
            if barriers.iter().any(|&a| intersects(b, a))
                || rows.iter().any(|r| {
                    !ids.contains(&r.line.source_index) && geo::overlap(r.b, b, false) >= 0.25
                })
                || collision(b, &[], blocks, 0.15, false)
            {
                continue;
            }
            if let Some(v) = block(&pairs(&ms), size, 0, -1, true)? {
                blocks.push(v);
                used.extend(ids)
            }
        }
    }
    Ok(())
}
/// 已完整包含的公式默认保留，仅允许相同唯一编号与严格增加的成员改写它。
pub(crate) fn keep(band: &Value, b: Box4, overlap: &[usize], blocks: &[Value]) -> bool {
    let proposed = sources(band);
    let enclosed = overlap
        .iter()
        .map(|&i| &blocks[i])
        .filter(|v| {
            let a = output(v);
            a[0] <= b[0] + 1. && a[1] <= b[1] + 1. && a[2] >= b[2] - 1. && a[3] >= b[3] - 1.
        })
        .collect::<Vec<_>>();
    if enclosed.is_empty() {
        return false;
    }
    let mut tags = re!(r"\\tag\{[^}]+\}").find_iter(content(band));
    let (Some(tag), None) = (tags.next(), tags.next()) else {
        return true;
    };
    !overlap.iter().all(|&i| {
        let ids = sources(&blocks[i]);
        !ids.is_empty() && ids.is_subset(&proposed)
    }) || !enclosed
        .into_iter()
        .all(|v| sources(v).len() < proposed.len() && content(v).matches(tag.as_str()).count() == 1)
        || overlap
            .iter()
            .map(|&i| content(&blocks[i]).matches("\\tag{").count())
            .sum::<usize>()
            != 1
}
/// 重新检查被切碎的编号公式，回收的成员后续不再作为正文输出。
pub(super) fn bands(
    ls: &[Item],
    blocks: &mut Vec<Value>,
    used: &mut Claimed,
    tables: &[Box4],
    size: Size,
    rules: &[PdfDrawingLine],
) -> Result<Claimed> {
    let (bands, _) = bands::spatial(ls, tables, size, rules)?;
    let mut recovered = Claimed::new();
    for band in bands {
        let b = output(&band);
        let overlaps = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, v)| (geo::overlap(b, output(v), true) >= 0.5).then_some(i))
            .collect::<Vec<_>>();
        if keep(&band, b, &overlaps, blocks) {
            continue;
        }
        let ids = members(&band)
            .chain(overlaps.iter().flat_map(|&i| members(&blocks[i])))
            .collect::<Claimed>();
        let ms = ls
            .iter()
            .filter(|l| ids.contains(&l.source_index))
            .map(|l| (l, l.ink()))
            .collect::<Vec<_>>();
        if let Some(v) = block(&ms, size, 0, members(&band).last().unwrap_or(-1), true)? {
            for i in overlaps.into_iter().rev() {
                blocks.remove(i);
            }
            blocks.push(v);
            used.extend(ids.iter().copied());
            recovered.extend(ids)
        }
    }
    Ok(recovered)
}
