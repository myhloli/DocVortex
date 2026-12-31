//! 三角句尾标志只在右栏边缘同基线、正文上下文和字形证据全部成立时并回所属行。
use super::*;
use lines::Row;
use lines::merge::{intersects, join};
pub(crate) type Rows = Vec<(BTreeSet<i64>, Item)>;
/// 分数线两边都有墨迹时保持二维公式，不用句末标志强行拉平。
fn stacked(members: &[&Item], rules: &[PdfDrawingLine], em: f64) -> bool {
    let b = union(members.iter().map(|l| l.ink())).unwrap();
    for r in rules
        .iter()
        .filter(|r| r.orientation == Orientation::Horizontal)
    {
        let [left, top, right, bottom] = r.bbox;
        if !(b[0] <= left && left < right && right <= b[2] && b[1] < top && top < b[3]) {
            continue;
        }
        let mut high = false;
        let mut low = false;
        for g in members
            .iter()
            .flat_map(|l| &l.chars)
            .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty())
            .filter_map(|c| c.tight_bbox.flatten())
        {
            if (left..=right).contains(&geo::center(g)[0]) {
                high |= (0.0..em).contains(&(top - g[3]));
                low |= (0.0..em).contains(&(g[1] - bottom));
                if high && low {
                    return true;
                }
            }
        }
    }
    false
}
/// 使用同一视觉行与相邻多行正文证明标志归属，排除图表内标识。
fn host<'a>(
    marker: &Item,
    lines: &'a [Item],
    fixed: &[Box4],
    rules: &[PdfDrawingLine],
) -> Option<Vec<&'a Item>> {
    let mut glyphs = marker
        .chars
        .iter()
        .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty());
    if glyphs.next()?.text != "▲" || glyphs.next().is_some() || marker.visual_row_id.is_none() {
        return None;
    }
    let b = marker.ink();
    let em = (b[3] - b[1]).max(marker.effective_height);
    let peers = lines
        .iter()
        .filter(|l| {
            !std::ptr::eq(*l, marker)
                && l.angle == 0
                && geo::axis_overlap(l.ink(), b, 1, false) > 0.
        })
        .collect::<Vec<_>>();
    let last = *peers
        .iter()
        .min_by(|a, b| b.bbox[2].total_cmp(&a.bbox[2]))?;
    if last.bbox[2] > b[0] || last.visual_row_id != marker.visual_row_id {
        return None;
    }
    let words = |l: &Item| re!(r"\b[A-Za-z]{3,}\b").find_iter(&l.text).count();
    let prose = lines
        .iter()
        .filter(|l| {
            !std::ptr::eq(*l, last)
                && l.angle == 0
                && (l.bbox[2] - marker.bbox[2]).abs() <= 1.5 * em
                && words(l) >= 3
        })
        .collect::<Vec<_>>();
    if prose.is_empty() {
        return None;
    }
    let mut m = vec![last];
    if words(last) < 2 || last.baseline.is_none() {
        let by_id = peers
            .into_iter()
            .map(|p| (p.source_index, p))
            .collect::<HashMap<_, _>>();
        while let Some(&prev) = by_id.get(&(m[0].source_index - 1)) {
            let l = prev.ink();
            let r = m[0].ink();
            if !(-em..=em).contains(&(r[0] - l[2])) || l[0] > r[0] + em {
                break;
            }
            m.insert(0, prev)
        }
    }
    let first = m[0];
    if m.iter().any(|l| l.semantic_type.is_some())
        || !(b[1] - 0.25 * em..=b[3] + 0.3 * em).contains(&first.baseline?)
    {
        return None;
    }
    let text = m
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let n = re!(r"\b[A-Za-z]{2,}\b").find_iter(&text).count();
    if !re!(r"\b[A-Za-z]{3,}\b").is_match(&text) {
        return None;
    }
    let same = prose
        .iter()
        .any(|l| (l.bbox[0] - first.bbox[0]).abs() <= 2. * em);
    if m.len() > 1 {
        if !same
            || stacked(&m, rules, em)
            || !re!(r"^[A-Za-z]{2,}\s").is_match(&first.text)
            || n < 2
            || m.iter().any(|l| l.ink()[3] - l.ink()[1] > 2. * em)
        {
            return None;
        }
    } else if n < 3 || first.text.contains(['=', '∈', '≤', '≥']) {
        let previous = prose
            .iter()
            .any(|l| first.bbox[1] > l.bbox[1] && first.bbox[1] - l.bbox[1] < 3. * em);
        if !same || !(previous || n >= 2 && re!(r"^[a-z]{2,}\s").is_match(&first.text)) {
            return None;
        }
    } else if !prose.iter().any(|l| l.bbox[0] <= first.bbox[0] + 2. * em) {
        return None;
    }
    let combined = m
        .iter()
        .fold(marker.bbox, |b, l| geo::union_pair(b, l.bbox));
    (!fixed.iter().any(|&r| intersects(combined, r))).then_some(m)
}
/// 句末三角只可归入一个互斥来源集合，保留原始字符和段末标记。
pub(crate) fn collect(
    lines: &[Item],
    fixed: &[Box4],
    size: Size,
    rules: &[PdfDrawingLine],
) -> Result<Rows> {
    let mut out: Rows = vec![];
    for marker in lines
        .iter()
        .filter(|l| l.angle == 0 && l.text.trim_matches(ucd::is_space) == "▲")
    {
        let Some(m) = host(marker, lines, fixed, rules) else {
            continue;
        };
        let ids = m
            .iter()
            .map(|l| l.source_index)
            .chain([marker.source_index])
            .collect::<BTreeSet<_>>();
        if out.iter().any(|(set, _)| !set.is_disjoint(&ids)) {
            continue;
        }
        let mut item = if m.len() == 1 {
            m[0].clone()
        } else {
            join(
                &m.iter()
                    .enumerate()
                    .map(|(i, l)| Row::at(i, l, size))
                    .collect::<Vec<_>>(),
                size,
            )?
        };
        item.ink_bbox = Some(geo::union_pair(item.ink(), marker.ink()));
        item.source_bbox = Some(geo::union_pair(
            item.source_bbox.unwrap_or(item.bbox),
            marker.source_bbox.unwrap_or(marker.bbox),
        ));
        item.bbox = geo::union_pair(item.bbox, marker.bbox);
        item.text = format!("{} ▲", item.text.trim_end_matches(ucd::is_space));
        item.chars.extend(marker.chars.iter().cloned());
        item.paragraph_terminal = true;
        out.push((ids, item))
    }
    Ok(out)
}
/// 在宿主行的原位置替换已经证明的片段，保持其它各行的输入顺序。
pub(crate) fn replace(lines: &mut Vec<Item>, rows: Rows) {
    if rows.is_empty() {
        return;
    }
    let used = rows
        .iter()
        .flat_map(|r| r.0.iter().copied())
        .collect::<HashSet<_>>();
    let mut by_id = rows
        .into_iter()
        .map(|(_, l)| (l.source_index, l))
        .collect::<HashMap<_, _>>();
    lines.retain_mut(|l| {
        if let Some(item) = by_id.remove(&l.source_index) {
            *l = item;
            true
        } else {
            !used.contains(&l.source_index)
        }
    })
}
