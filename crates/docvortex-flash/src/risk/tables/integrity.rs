//! 回到字符基线检查两个不同列是否同时粘连了多行数值，并检查表底游离的汇总行。
use super::*;
use physical::{Row, rows};
/// 单元格候选需包含一个可读取的物理数值。
fn number(t: &str) -> bool {
    re!(r"\d+(?:\.\d+)?").is_match(t)
}
/// 物理行里的数值可带百分号、括号和正负号。
fn value(t: &str) -> bool {
    re!(r"^[()\d.,±+−–%/\-]+$").is_match(t) && number(t)
}
/// 数字内部可留字间距，原始行之间不得增加空白，三行证据仅需前缀匹配。
fn matches_cell(mut cell: &str, values: &[&str]) -> bool {
    for value in values {
        for (i, c) in value.chars().enumerate() {
            if i > 0 {
                cell = cell.trim_start_matches(ucd::is_space)
            }
            let Some(rest) = cell.strip_prefix(c) else {
                return false;
            };
            cell = rest;
        }
    }
    values.len() != 2 || cell.is_empty()
}
/// 从同一数据列中延伸不同基线上的连续值；同一行命中多列时停止该候选。
fn values<'a>(
    rows: &'a [Row],
    i: usize,
    segment: &'a physical::Segment,
    n: usize,
    measurement: bool,
) -> Option<Vec<&'a str>> {
    let b = segment.b;
    let mut found = vec![segment.text.as_str()];
    for row in rows[i + 1..]
        .iter()
        .take(if measurement { 1 } else { usize::MAX })
    {
        let mut candidates = row.parts.iter().filter(|s| {
            let q = s.b;
            (q[0] - b[0])
                .abs()
                .min((q[2] - b[2]).abs())
                .min((q[0] + q[2] - b[0] - b[2]).abs() / 2.)
                < rows[i].em
                && value(&s.text)
        });
        let Some(first) = candidates.next() else {
            continue;
        };
        if candidates.next().is_some() {
            break;
        }
        found.push(&first.text);
        if found.len() == n {
            break;
        }
    }
    if found.len() < n || found.iter().all(|&s| s == found[0]) {
        return None;
    }
    if n == 2 {
        let (a, b) = (found[0], found[1]);
        if !a.starts_with('(')
            && ((b.starts_with('(') && b.ends_with(')')) || (b.ends_with('%') && !a.ends_with('%')))
        {
            return None;
        }
    }
    if measurement
        && !found
            .iter()
            .all(|t| re!(r"^(?:\d+\.\d+|\d{2,})$").is_match(t))
    {
        return None;
    }
    Some(found)
}
/// 可解释成单个合法数字的小数拆分要升级为三行证据，避免误判计量值。
fn joined(rows: &[Row], cells: &[&str], n: usize, measurement: bool) -> bool {
    let physical = rows
        .iter()
        .flat_map(|row| row.parts.iter().map(|s| s.text.as_str()))
        .collect::<HashSet<_>>();
    let cells = cells
        .iter()
        .filter_map(|&text| {
            let compact = text.split_whitespace().collect::<String>();
            if physical.contains(compact.as_str()) {
                return None;
            }
            let single =
                n == 2 && re!(r"^[+-]?(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d+)?%?$").is_match(&compact);
            Some((text, single))
        })
        .collect::<Vec<_>>();
    if cells.iter().filter(|c| !c.1).count() < 2 {
        return false;
    }
    let mut ambiguous = false;
    for (i, row) in rows.iter().enumerate() {
        let mut hits = Vec::<(usize, Box4, bool)>::new();
        for seg in &row.parts {
            if !value(&seg.text) {
                continue;
            }
            let Some(values) = values(rows, i, seg, n, measurement) else {
                continue;
            };
            let split = n == 2
                && (values[0].ends_with(['.', ','])
                    || values[1].starts_with(['.', ','])
                    || (values[0].contains('.') && values[1].chars().all(ucd::is_digit)));
            for (j, &(cell, single)) in cells.iter().enumerate() {
                if !matches_cell(cell, &values) {
                    continue;
                }
                for &(col, b, prior) in &hits {
                    if col != j && b[2] < seg.b[0] {
                        if !(prior || split || single) {
                            return true;
                        }
                        ambiguous = true
                    }
                }
                hits.push((j, seg.b, split || single))
            }
        }
    }
    ambiguous
        && !measurement
        && n == 2
        && joined(
            rows,
            &cells
                .iter()
                .filter(|s| !s.1)
                .map(|s| s.0)
                .collect::<Vec<_>>(),
            3,
            false,
        )
}
/// 大表中出现候选数字列时核对物理行数量与 HTML 行，忽略显式多段和嵌套表格。
fn collapsed(p: &Block, b: Box4, lines: &[Line]) -> Option<String> {
    let html = p.get("content").as_str()?;
    if !html.trim_start_matches(ucd::is_space).starts_with("<table") || geo::area(p.b) < 0.04 {
        return None;
    }
    let table = Grid::parse(html)?;
    let n = table.rows.len();
    let data = table
        .rows
        .iter()
        .filter(|r| r.iter().any(|c| c.data))
        .count();
    let candidates = table
        .rows
        .iter()
        .map(|row| {
            row.iter()
                .filter(|c| c.data && c.single_line)
                .map(|c| c.text.as_str())
                .collect::<Vec<_>>()
        })
        .filter(|r| {
            r.iter()
                .filter(|c| {
                    re!(r"\d+(?:\.\d+)?").find_iter(c).take(2).count() == 2
                        || re!(r"\d{2,}").is_match(c)
                })
                .take(2)
                .count()
                == 2
        })
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return None;
    }
    let mut physical = rows(lines, b, true);
    physical.retain(|r| r.parts.len() >= 2);
    let count = physical.len();
    if count == n + 1 && count >= 3 && candidates.iter().any(|c| joined(&physical, c, 2, true)) {
        return Some(format!(
            "表格 {count} 条物理多列行仅输出 {n} 条 HTML 行，同一行两列精确粘连相邻测量值"
        ));
    }
    let deep = count >= 4 && (n <= 2 || data == 1);
    let pair = count >= 3.max(n + 2);
    if candidates.iter().any(|c| {
        (deep && joined(&physical, c, 3, false)) || (pair && joined(&physical, c, 2, false))
    }) {
        return Some(format!(
            "表格 {count} 条物理多列行仅输出 {n} 条 HTML 行，同一行至少两列粘连了跨基线的数值"
        ));
    }
    None
}
/// 在表底小范围内检查总计行或带闭合横线的数据行，同时排除来源说明和已有成员。
pub(in crate::risk) fn risk(
    bs: &[Block],
    size: Size,
    lines: &[Line],
    geometry: Option<&Vectors>,
) -> Option<Risk> {
    let owners = bs
        .iter()
        .filter(|p| p.valid)
        .map(|p| absolute(p.b, size))
        .collect::<Vec<_>>();
    let mut best = None;
    for p in bs
        .iter()
        .filter(|p| p.k == "table" && p.upright() && depth(p.b) >= 0.08)
    {
        let b = absolute(p.b, size);
        if let Some(reason) = collapsed(p, b, lines) {
            return Some((50, reason));
        }
        let band = [
            b[0] - 0.02 * size[0],
            b[3] - 0.005 * size[1],
            b[2] + 0.02 * size[0],
            b[3] + 0.045 * size[1],
        ];
        for row in rows(lines, band, true) {
            let text = row.text(" ");
            if re!(r"(?i)^(?:notes?\b|sources?\b|注[：:]|资料来源|数据来源|来源)").is_match(&text)
                || !number(&text)
                || row
                    .parts
                    .iter()
                    .any(|s| owners.iter().any(|&q| geo::overlap(s.b, q, false) >= 0.5))
            {
                continue;
            }
            let bottom = row
                .parts
                .iter()
                .map(|s| s.b[3])
                .fold(f64::NEG_INFINITY, f64::max);
            let ruled = row.parts.len() >= 2
                && geometry.is_some_and(|g| {
                    g.drawing_lines.iter().any(|l| {
                        l.orientation == Orientation::Horizontal
                            && (bottom..=band[3]).contains(&l.bbox[1])
                            && geo::axis_overlap(b, l.bbox, 0, false) >= 0.7 * width(b)
                    })
                });
            if ruled || re!(r"(?i)合计|总计|小计|\b(?:total|subtotal|sum)\b").is_match(&text)
            {
                best = Some((
                    30,
                    format!(
                        "表底 y={:0.3} 下方的汇总或带边线数据行没有输出块承接",
                        p.b[3]
                    ),
                ))
            }
        }
    }
    best
}
