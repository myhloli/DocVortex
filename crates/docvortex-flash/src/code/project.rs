//! 按实际物理行投影代码。只有网格证据完整时才恢复换行、缩进及行外编号。
use super::*;

/// 重复片段只读取每个字形一次，保留原始成员遍历次序。
fn text(items: &[&Item], b: Box4, angle: i32, blank: bool) -> String {
    let mut seen = HashSet::new();
    let chars = items
        .iter()
        .flat_map(|l| &l.chars)
        .filter(|c| seen.insert(c.char_idx))
        .cloned()
        .collect::<Vec<_>>();
    table::project_pdf_spatial_text(&chars, b, angle, blank, false)
}
/// 尝试用视觉行间距和等宽字的推进量恢复空行和缩进。
fn physical(ordered: &[&Item]) -> Option<String> {
    let mut groups = indexmap::IndexMap::new();
    for &l in ordered {
        groups
            .entry(l.visual_row_id?)
            .or_insert_with(Vec::new)
            .push(l)
    }
    let rows = groups
        .into_values()
        .map(|row| {
            let b = union(row.iter().map(|l| l.bbox)).unwrap();
            (row, b)
        })
        .collect::<Vec<_>>();
    let deltas = rows
        .windows(2)
        .map(|p| p[1].1[1] - p[0].1[1])
        .collect::<Vec<_>>();
    let [widths, _] = panel::support(ordered).1;
    if deltas.is_empty() || deltas.iter().any(|&d| d <= 0.) || widths.is_empty() {
        return None;
    }
    let pitch = panel::pitch(deltas.clone());
    let cell = median(widths);
    let left = rows.iter().map(|(_, b)| b[0]).reduce(f64::min)?;
    let mut out = String::new();
    for (i, (items, b)) in rows.into_iter().enumerate() {
        let t = text(&items, b, 0, false);
        if t.is_empty() || t.contains('\n') {
            return None;
        }
        let gap = if i == 0 {
            0
        } else {
            (deltas[i - 1] / pitch).round_ties_even().max(1.) as usize
        };
        let spaces = ((b[0] - left) / cell).round_ties_even() as usize;
        out.try_reserve(gap.checked_add(spaces)?).ok()?;
        out.extend(std::iter::repeat_n('\n', gap));
        out.extend(std::iter::repeat_n(' ', spaces));
        out.push_str(&t)
    }
    Some(out)
}
/// 仅当外侧编号和代码首行来自同一视觉行时，将两者记录为相邻项。
fn numbered(members: &[&Item], lines: &[&Item], b: Box4) -> Option<(String, i64)> {
    if !members.iter().any(|l| l.preserve_split_boundary) {
        return None;
    }
    let mut sorted = members.to_vec();
    sorted.sort_by(|l, r| order(l.bbox, r.bbox));
    let first = sorted[0];
    if !first.preserve_split_boundary || first.visual_row_id.is_none() {
        return None;
    }
    let mut markers = lines.iter().filter(|l| {
        l.visual_row_id == first.visual_row_id
            && l.preserve_split_boundary
            && l.bbox[2] <= b[0]
            && re!(r"^[0-9]{1,3}[.)]$").is_match(&l.text)
    });
    let marker = markers.next()?.source_index;
    if markers.next().is_some() {
        return None;
    }
    Some((physical(&sorted)?, marker))
}
/// 只有每一行都能与原始字符一一对齐，才拆开挤在一起的多个右花括号。
fn braces(content: &str, members: &[&Item], b: Box4) -> Option<String> {
    let pattern = re!(r"(?m)^[ \t]*(?:\}[ \t]*){2,}$");
    if !pattern.is_match(content) {
        return None;
    }
    let (ratio, widths) = panel::support(members);
    if ratio < 0.8
        || !panel::stable(&widths)
        || !panel::spatial(members, b, median(widths.into_iter().flatten().collect()))
    {
        return None;
    }
    let mut ordered = members.to_vec();
    ordered.sort_by(|a, b| order(a.bbox, b.bbox));
    let value = physical(&ordered)?;
    let mut rows = value
        .lines()
        .filter(|l| !l.trim_matches(ucd::is_space).is_empty())
        .peekable();
    let mut changed = false;
    for line in content
        .lines()
        .filter(|l| !l.trim_matches(ucd::is_space).is_empty())
    {
        if rows.next_if_eq(&line).is_some() {
            continue;
        }
        if !pattern.is_match(line) {
            return None;
        }
        for _ in line.matches('}') {
            if rows.next()?.trim_matches(ucd::is_space) != "}" {
                return None;
            }
        }
        changed = true
    }
    (rows.next().is_none()
        && (changed || value.matches('\n').count() > content.matches('\n').count()))
    .then_some(value)
}
/// 缺少可用字符时按稳定的行中心排序保留文本。
fn fallback(items: &[&Item]) -> String {
    let mut sorted = items.to_vec();
    sorted.sort_by(|a, b| {
        let [x, y] = geo::center(a.bbox);
        let [u, v] = geo::center(b.bbox);
        round(y, 1)
            .total_cmp(&round(v, 1))
            .then(x.total_cmp(&u))
            .then(a.source_index.cmp(&b.source_index))
    });
    let content = sorted
        .into_iter()
        .map(|l| l.text.as_str())
        .filter(|t| !t.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    docvortex_core::text_pipeline::clean_pdf_text(&content, true, false)
        .trim_matches(ucd::is_space)
        .to_string()
}
/// 只有文本成功物化的清单才认领成员；输出按页面上边界排序。
pub(super) fn materialize(
    lines: &[&Item],
    found: Vec<Candidate>,
    layout: bool,
) -> (Vec<Value>, Ids) {
    if found.is_empty() {
        return Default::default();
    }
    let by_id = lines
        .iter()
        .map(|&l| (l.source_index, l))
        .collect::<BTreeMap<_, _>>();
    let mut blocks = vec![];
    let mut claimed = Ids::new();
    for c in found {
        let members = c
            .line_indices
            .iter()
            .filter_map(|i| by_id.get(i).copied())
            .collect::<Vec<_>>();
        if members.is_empty() {
            continue;
        }
        let (mut content, marker) = if let Some((t, n)) = numbered(&members, lines, c.bbox) {
            (t, Some(n))
        } else {
            let mut value = text(&members, c.bbox, c.angle, true);
            if c.angle == 0
                && let Some(t) = braces(&value, &members, c.bbox)
            {
                value = t
            }
            (value, None)
        };
        if content.is_empty() {
            content = fallback(&members)
        }
        if content.is_empty() {
            continue;
        }
        let mut block = json!({"type":"code","bbox":c.bbox,"angle":c.angle,"content":content});
        if let Some(i) = marker {
            block["_code_external_marker"] = i.into()
        }
        lines::retain_members(&mut block, members.into_iter(), layout);
        claimed.extend(c.line_indices);
        blocks.push((c.bbox, block));
    }
    blocks.sort_by(|l, r| order(l.0, r.0));
    (blocks.into_iter().map(|(_, b)| b).collect(), claimed)
}
