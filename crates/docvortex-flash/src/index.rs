//! 目录按阅读方向独立识别。先在视觉行上寻找有序条目，再用页码列、行距和题名确认归属。
use super::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const MIN: usize = 5;

/// 识别目录行末尾独立的页码，包含全角数字及罗马数字。
pub(crate) fn ends_in_page_number(text: &str) -> bool {
    re!(r"(?:^|[^A-Za-z0-9０-９])(?:[0-9０-９]+|[ivxlcdmIVXLCDM]+)[\s.。．、,，;；:：)）\]】]*$")
        .is_match(text.trim_end_matches(ucd::is_space))
}
#[derive(Clone)]
struct Row {
    members: Vec<usize>,
    boxes: Vec<Box4>,
    b: Box4,
    text: String,
    paged: bool,
    em: f64,
    max_height: f64,
}
/// 点线引导符常拉低字号，用实际字母和数字的字墨高度校正。
fn height(l: &Item, b: Box4) -> f64 {
    let h = l.height(b);
    if !re!(r"(?:[.．·]\s*){3,}").is_match(&l.text) {
        return h;
    }
    let hs = l
        .chars
        .iter()
        .filter(|c| {
            !c.text.is_empty()
                && c.text
                    .chars()
                    .all(|u| ucd::is_alpha(u) || ucd::is_numeric(u))
        })
        .filter_map(|c| {
            let b = geo::rotate(c.bbox.0, [1.; 2], l.angle);
            (b[3] > b[1]).then_some(b[3] - b[1])
        })
        .collect::<Vec<_>>();
    if hs.is_empty() { h } else { h.max(median(hs)) }
}
impl Row {
    /// 保留每片段的方向局部框，页码只允许出现在整行末端。
    fn new(pairs: Vec<(usize, Box4)>, lines: &[Item], skip_empty: bool) -> Self {
        let (members, boxes): (Vec<_>, Vec<_>) = pairs.into_iter().unzip();
        let b = union(boxes.iter().copied()).unwrap();
        let text = members
            .iter()
            .map(|&i| lines[i].text.trim_matches(ucd::is_space))
            .filter(|t| !skip_empty || !t.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let paged = ends_in_page_number(&text);
        let em = median(
            members
                .iter()
                .zip(&boxes)
                .map(|(&i, &r)| height(&lines[i], r))
                .collect(),
        );
        let max_height = members
            .iter()
            .map(|&i| height(&lines[i], b))
            .fold(0., f64::max);
        Self {
            members,
            boxes,
            b,
            text,
            paged,
            em,
            max_height,
        }
    }
    /// 判断是否带有明确的中英文目录标题。
    fn heading(&self) -> bool {
        re!(r"(?i)^(?:(?:table\s+of\s+)?contents|目\s*录)$")
            .is_match(self.text.trim_matches(ucd::is_space))
    }
    /// 获得行的首段字体，侧列页码可以使用另一字体。
    fn font<'a>(&self, lines: &'a [Item]) -> Option<&'a lines::Signature> {
        lines[self.members[0]].font_signature.as_ref()
    }
    /// 计算当前行和前一行的中心距离。
    fn pitch(&self, prev: &Row) -> f64 {
        geo::center(self.b)[1] - geo::center(prev.b)[1]
    }
    /// 横向分隔的页码或标题碎片仍按原索引保留。
    fn parts(&self) -> impl Iterator<Item = (usize, Box4)> + '_ {
        self.members.iter().copied().zip(self.boxes.iter().copied())
    }
}
/// 同视觉行优先，跨行号再按中轴相邻且不相交的条件并合。
fn rows(lines: &[Item], size: Size, angle: i32) -> Vec<Row> {
    let mut groups = indexmap::IndexMap::new();
    for (i, l) in lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.angle == angle && l.semantic_type.is_none())
    {
        let b = l.local(size);
        if b[3] - b[1] > 1.7 * height(l, b) {
            continue;
        }
        let id = l
            .visual_row_id
            .map_or((false, l.source_index), |v| (true, v as i64));
        groups.entry(id).or_insert_with(Vec::new).push((i, b));
    }
    let mut rows = groups
        .into_values()
        .filter_map(|mut group| {
            group.sort_by(|(i, a), (j, b)| {
                a[0].total_cmp(&b[0]).then_with(|| {
                    (lines[*i].run_index, lines[*i].source_index)
                        .cmp(&(lines[*j].run_index, lines[*j].source_index))
                })
            });
            let r = Row::new(group, lines, true);
            (!r.text.is_empty()).then_some(r)
        })
        .collect::<Vec<_>>();
    let key = |r: &Row| r.members.iter().map(|&i| lines[i].source_index).min();
    rows.sort_by(|a, b| {
        a.b[1]
            .total_cmp(&b.b[1])
            .then(a.b[0].total_cmp(&b.b[0]))
            .then_with(|| key(a).cmp(&key(b)))
    });
    let mut out: Vec<Row> = vec![];
    for r in rows {
        if let Some(prev) = out.last_mut() {
            let (p, b) = (prev.b, r.b);
            if r.pitch(prev).abs() <= 0.35 * (p[3] - p[1]).max(b[3] - b[1])
                && (b[0] >= p[2] || p[0] >= b[2])
            {
                let mut pairs = prev.parts().chain(r.parts()).collect::<Vec<_>>();
                pairs.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]));
                *prev = Row::new(pairs, lines, false);
                continue;
            }
        }
        out.push(r)
    }
    out
}
/// 单独处理没有页码但具备题名、连续序号、同级缩进与一致字体的目录。
fn unpaged<'a>(rows: &'a [Row], lines: &[Item]) -> Vec<(&'a Row, Vec<Row>)> {
    let mut result = vec![];
    for (pos, title) in rows
        .iter()
        .enumerate()
        .take(rows.len().saturating_sub(1))
        .filter(|(_, r)| r.heading())
    {
        let first = &rows[pos + 1];
        let h = first.em;
        let Some(font) = first.font(lines) else {
            continue;
        };
        if h <= 0.
            || !(0.0..=6. * h).contains(&(first.b[1] - title.b[3]))
            || !(1.1..=3.).contains(&(title.em / h))
        {
            continue;
        }
        let numbered = re!(r"^(\d+)[.)]\s*(\S.+)$");
        let number = |s: &str| {
            s.chars().try_fold(0usize, |n, c| {
                n.checked_mul(10)?
                    .checked_add(ucd::decimal_value(c)? as usize)
            })
        };
        if numbered.captures(&first.text).and_then(|m| number(&m[1])) != Some(1) {
            continue;
        }
        let mut chosen = vec![];
        for r in &rows[pos + 1..] {
            if r.em < 0.5 * h && r.text.chars().all(ucd::is_decimal) {
                continue;
            }
            let Some(m) = numbered.captures(&r.text) else {
                break;
            };
            if number(&m[1]) != Some(chosen.len() + 1)
                || r.paged
                || re!(r"[A-Za-z]+").find_iter(&m[2]).count() > 14
                || re!(r"[\u4e00-\u9fff]").find_iter(&m[2]).count() > 50
                || re!(r"[.!?。！？]\s*$").is_match(&m[2])
                || !(0.9..=1.1).contains(&(r.em / h))
                || r.members
                    .iter()
                    .any(|&i| lines[i].font_signature.as_ref() != Some(font))
                || (r.b[0] - first.b[0]).abs() > 0.5 * h
                || chosen
                    .last()
                    .is_some_and(|p| !(0.8 * h..=3. * h).contains(&r.pitch(p)))
            {
                break;
            }
            chosen.push(r.clone());
        }
        if chosen.len() >= MIN {
            result.push((title, chosen))
        }
    }
    result
}
/// 以行实际外框估计目录主体高度，避免除以零。
fn scale(rs: &[Row]) -> f64 {
    median(rs.iter().map(|r| (r.b[3] - r.b[1]).max(0.1)).collect())
}
/// 题名在首个条目正上方，允许显式题名使用更大的段距。
fn heading<'a>(prev: Option<&'a Row>, rs: &[Row], w: f64) -> Option<&'a Row> {
    let p = prev?;
    let b = p.b;
    if p.paged
        || b[2] - b[0] > 0.4 * w
        || (geo::center(b)[0] - 0.5 * w).abs() > 0.15 * w && !p.heading()
    {
        return None;
    }
    let h = scale(rs);
    let limit = if p.heading() { 12. } else { 5. };
    (1.25 * h..=limit * h)
        .contains(&rs[0].pitch(p))
        .then_some(p)
}
/// 同时验证页码列、正文宽度、左边界及纵向节距，抑制数表误认。
fn stable(rs: &[Row], w: f64, explicit: bool) -> bool {
    let n = rs.len() as f64;
    if rs.len() < MIN || w <= 0. {
        return false;
    }
    if !explicit
        && rs
            .iter()
            .filter(|r| {
                r.text
                    .split(ucd::is_space)
                    .filter(|s| re!(r"^[(（]?[+-]?\d[\d,]*(?:\.\d+)?[)）]?$").is_match(s))
                    .count()
                    >= 3
            })
            .count() as f64
            >= (0.5 * n).max(3.)
    {
        return false;
    }
    let rights = rs
        .iter()
        .filter(|r| r.paged)
        .map(|r| r.b[2])
        .collect::<Vec<_>>();
    if rights.len() < ((0.7 * n).ceil() as usize).max(4) {
        return false;
    }
    let h = scale(rs);
    let x = median(rights.clone());
    let tol = (1.5 * h).max(0.02 * w);
    if x < (if explicit { 0.5 } else { 0.75 }) * w
        || rights.iter().filter(|v| (**v - x).abs() <= tol).count() as f64 / (rights.len() as f64)
            < 0.7
    {
        return false;
    }
    if rs
        .iter()
        .filter(|r| r.b[2] - r.b[0] >= (if explicit { 0.4 } else { 0.55 }) * w)
        .count() as f64
        / n
        < 0.7
        && rs
            .iter()
            .filter(|r| {
                let b = r.boxes.last().unwrap();
                r.members.len() >= 2 && b[0] >= 0.75 * w && b[2] - b[0] <= (0.12 * w).max(4. * h)
            })
            .count()
            < 2
    {
        return false;
    }
    if rs.iter().filter(|r| r.b[0] <= 0.3 * w).count() as f64 / n < 0.7 {
        return false;
    }
    let pitches = rs.windows(2).map(|r| r[1].pitch(&r[0])).collect::<Vec<_>>();
    if pitches.iter().any(|&v| v <= 0.) {
        return false;
    }
    let pitch = median(pitches.clone());
    pitches
        .iter()
        .filter(|&&v| (0.55 * pitch..=1.75 * pitch).contains(&v))
        .count() as f64
        / pitches.len() as f64
        >= 0.7
}
/// 有两处以上同级样式的章节名时恢复最前面的无页码分组标题。
fn leading(prev: Option<&Row>, rs: &[Row], lines: &[Item]) -> bool {
    let Some(p) = prev else { return false };
    let marker =
        re!(r"(?i)^(?:part|chapter|section|book|volume|vol\.)\s+(?:[IVXLCDM]+|\d+)[.：:\s]");
    let h = p.em;
    !p.paged
        && marker.is_match(&p.text)
        && p.font(lines).is_some()
        && h > 0.
        && (0.25 * h..=3. * h).contains(&(rs[0].b[1] - p.b[3]))
        && rs
            .iter()
            .filter(|r| {
                !r.paged
                    && marker.is_match(&r.text)
                    && r.font(lines) == p.font(lines)
                    && (0.9..=1.1).contains(&(r.em / h))
                    && (r.b[0] - p.b[0]).abs() <= 0.5 * h
            })
            .count()
            >= 2
}
/// 把与标签同级且位于页码左侧的续行插回标签和页码之间。
fn join(rs: &[Row], lines: &[Item]) -> Vec<Row> {
    let mut out: Vec<Row> = vec![];
    for r in rs {
        if let Some(p) = out.last_mut()
            && p.paged
            && !r.paged
            && p.members.len() >= 2
        {
            let h = p.em;
            let last = *p.members.last().unwrap();
            let b = *p.boxes.last().unwrap();
            if re!(r"^[\d０-９ivxlcdmIVXLCDM]+$")
                .is_match(lines[last].text.trim_matches(ucd::is_space))
                && b[0] > p.b[0] + 8. * h
                && !re!(r"(?i)^(?:part|chapter|section|\d+[.)])\b").is_match(&r.text)
                && p.font(lines).is_some()
                && r.members
                    .iter()
                    .all(|&i| lines[i].font_signature.as_ref() == p.font(lines))
                && (0.9..=1.1).contains(&(r.em / h))
                && (r.b[0] - p.b[0]).abs() <= 0.5 * h
                && (-0.25 * h..=0.75 * h).contains(&(r.b[1] - p.b[3]))
                && r.b[2] < b[0] - h
            {
                *p = Row::new(
                    p.parts()
                        .take(p.members.len() - 1)
                        .chain(r.parts())
                        .chain([(last, b)])
                        .collect(),
                    lines,
                    false,
                );
                p.paged = true;
                continue;
            }
        }
        out.push(r.clone())
    }
    out
}
/// 在垂直连贯带中定位连续目录块，第二轮可以在无标题的续页继续识别。
fn paged<'a>(
    rows: &'a [Row],
    lines: &[Item],
    w: f64,
    require_title: bool,
    explicit_only: bool,
) -> Vec<(Option<&'a Row>, Vec<Row>)> {
    if rows.len() < MIN {
        return vec![];
    }
    let mut result = vec![];
    let pitch = 3.25 * median(rows.iter().map(|r| r.max_height).collect()).max(0.1);
    let mut start = 0;
    while start < rows.len() {
        let mut end = start + 1;
        while end < rows.len() && !rows[end].heading() && rows[end].pitch(&rows[end - 1]) <= pitch {
            end += 1
        }
        let mut lo = start;
        let mut hi = end;
        start = end;
        while lo < hi && !rows[lo].paged {
            lo += 1
        }
        while hi > lo
            && (!rows[hi - 1].paged || re!(r"^[\d\sivxlcdmIVXLCDM]+$").is_match(&rows[hi - 1].text))
        {
            hi -= 1
        }
        if hi - lo < MIN {
            continue;
        }
        let rs = &rows[lo..hi];
        let prev = lo.checked_sub(1).map(|i| &rows[i]);
        let title = heading(prev, rs, w);
        let explicit = title.is_some_and(Row::heading);
        if explicit_only && !explicit
            || require_title && title.is_none()
            || !stable(rs, w, explicit)
        {
            continue;
        }
        if leading(prev, rs, lines) {
            lo -= 1
        }
        result.push((title, join(&rows[lo..hi], lines)));
    }
    result
}
/// 将选中的目录成员换回原页坐标，来源索引和可视字形范围分别保留。
fn emit(
    lines: &mut [Item],
    size: Size,
    heading: Option<&Row>,
    rs: &[Row],
    layout: bool,
    used: &mut BTreeSet<usize>,
) -> Value {
    if let Some(title) = heading {
        for &i in &title.members {
            lines[i].semantic_type = Some("paragraph_title".into())
        }
    }
    let ids = rs
        .iter()
        .flat_map(|r| r.members.iter().copied())
        .collect::<Vec<_>>();
    for &i in &ids {
        lines[i].semantic_type = Some("index".into());
        used.insert(i);
    }
    let mut block = json!({"type":"index","bbox":union(ids.iter().map(|&i|lines[i].bbox)),"angle":lines[ids[0]].angle,"content":rs.iter().map(|r|r.text.as_str()).collect::<Vec<_>>().join("\n")});
    let members = ids.iter().map(|&i| &lines[i]);
    if let Some(b) = lines::tight_group(members.clone(), size) {
        block["_tight_output_bbox"] = json!(b)
    }
    lines::retain_members(&mut block, members, layout);
    block
}
/// 用行在输入列表中的位置标记所有权，避免同源的多段文字互相覆盖。
pub(crate) fn extract(
    lines: &mut [Item],
    size: Size,
    barriers: &[Box4],
    require_title: bool,
    explicit: bool,
    layout: bool,
) -> (Vec<Value>, BTreeSet<usize>) {
    let mut used = BTreeSet::new();
    let mut blocks = vec![];
    let angles = lines
        .iter()
        .filter(|l| l.semantic_type.is_none())
        .map(|l| l.angle)
        .collect::<BTreeSet<_>>();
    for angle in angles {
        let mut rows = rows(lines, size, angle);
        if rows.len() < MIN {
            continue;
        }
        let w = size[usize::from(matches!(angle, 90 | 270))];
        let boxes = barriers
            .iter()
            .map(|&b| geo::rotate(b, size, angle))
            .collect::<Vec<_>>();
        rows.retain(|r| !boxes.iter().any(|&b| geo::overlap(r.b, b, true) >= 0.35));
        for (t, c) in unpaged(&rows, lines) {
            blocks.push(emit(lines, size, Some(t), &c, layout, &mut used))
        }
        rows.retain(|r| !r.members.iter().any(|i| used.contains(i)));
        for (t, c) in paged(&rows, lines, w, require_title, explicit) {
            blocks.push(emit(lines, size, t, &c, layout, &mut used))
        }
    }
    (blocks, used)
}

/// 核对测试指定的目录候选行身份。子序列只由生产判据选出，重复字符串仍保留不同来源。
#[cfg(feature = "validation")]
pub(crate) fn check_selection(q: &Value) -> Value {
    let mut ls = vec![];
    let mut owner = vec![];
    let mut rows = vec![];
    for (i, r) in q["rows"].as_array().unwrap().iter().enumerate() {
        let start = ls.len();
        ls.extend(crate::validation::rows(&mut r["members"].clone()));
        owner.resize(ls.len(), i);
        let boxes: Vec<Box4> = serde_json::from_value(r["local_member_bboxes"].clone()).unwrap();
        assert_eq!(boxes.len(), ls.len() - start);
        let mut row = Row::new((start..ls.len()).zip(boxes).collect(), &ls, false);
        row.text = r["content"].as_str().unwrap().to_owned();
        row.paged = r["ends_in_page_number"].as_bool().unwrap();
        row.b = serde_json::from_value(r["local_bbox"].clone()).unwrap();
        rows.push(row)
    }
    if let Some(candidate) = q.get("candidate") {
        let mut ids: Vec<usize> = serde_json::from_value(candidate.clone()).unwrap();
        if let Some(&first) = ids.first().filter(|i| **i > 0) {
            let rs = ids.iter().map(|&i| rows[i].clone()).collect::<Vec<_>>();
            if leading(rows.get(first - 1), &rs, &ls) {
                ids.insert(0, first - 1)
            }
        }
        return json!(ids);
    }
    let position = |r: &Row| owner[r.members[0]];
    json!(
        unpaged(&rows, &ls)
            .iter()
            .map(|(heading, parts)| (
                position(heading),
                parts.iter().map(position).collect::<Vec<_>>()
            ))
            .collect::<Vec<_>>()
    )
}
