//! 结构段落的物理行证据。只有连续文字、列位置和间距同时支持，才拆分或释放一段标签。
use super::*;
use crate::inline::detection::bold;
use docvortex_core::median;

pub(super) struct Line {
    pub b: Box4,
    pub y: f64,
    pub em: f64,
    pub text: String,
    bold: bool,
}
/// 松框用于字号和基线，墨迹框用于可见范围。
fn loose(c: &Char) -> Box4 {
    c.loose_bbox.flatten().unwrap_or(c.bbox.0)
}
/// 按源字顺序还原合成空格，避免将单个粗体引导词当作整行标题。
fn line(chars: &[&Char]) -> Line {
    let mut boxes = vec![];
    let mut sizes = vec![];
    let mut bases = vec![];
    let mut text = String::new();
    let (mut heavy, mut regular) = (0, 0);
    let mut right = None;
    for c in chars {
        if !visible(c) {
            if !text.is_empty() && !text.ends_with(' ') {
                text.push(' ')
            }
            continue;
        }
        let b = loose(c);
        let em = b[3] - b[1];
        if right.is_some_and(|x: f64| b[0] - x > 0.18 * em) && !text.ends_with(' ') {
            text.push(' ')
        }
        text.push_str(&c.text);
        right = Some(b[2]);
        boxes.push(ink(c));
        sizes.push(em);
        bases.push(c.origin.map_or(b[3], |v| v[1]));
        if bold(c) {
            heavy += 1
        } else if c.text.chars().all(ucd::is_alpha) {
            regular += 1
        }
    }
    let is_bold = heavy as f64 >= 0.85 * boxes.len() as f64 && regular < 4;
    Line {
        b: boxes.into_iter().reduce(geo::union_pair).unwrap(),
        y: median(bases),
        em: median(sizes),
        text: text.trim_matches(is_space).into(),
        bold: is_bold,
    }
}
/// 大幅移行、字形横向回退和列间净空都开始新行；脚标随正文。
pub(super) fn lines(members: &[&Object]) -> Vec<Line> {
    let mut lines = vec![];
    let mut chars = vec![];
    let (mut left, mut right, mut base, mut scale) = (0., 0., 0., 0.);
    for c in members.iter().flat_map(|o| &o.chars) {
        if !visible(c) {
            if !chars.is_empty() && c.text == " " {
                chars.push(c)
            }
            continue;
        }
        let b = loose(c);
        let em = b[3] - b[1];
        if em <= 0. {
            continue;
        }
        let y = c.origin.map_or(b[3], |v| v[1]);
        let script = em < 0.85 * scale && (y - base).abs() <= 0.65 * scale;
        if !chars.is_empty()
            && (!script && (y - base).abs() > 0.45 * em
                || b[0] < left - 0.5 * em
                || b[0] - right > 1.5 * em)
        {
            lines.push(line(&chars));
            chars.clear();
        }
        if chars.is_empty() {
            base = y;
            scale = em
        }
        chars.push(c);
        left = b[0];
        right = b[2]
    }
    if !chars.is_empty() {
        lines.push(line(&chars))
    }
    lines
}
/// 同一列必须至少有两个相互支持的项目，数字项目要求编号连续。
pub(crate) fn stacked<'a>(rows: impl Iterator<Item = (f64, f64, f64, &'a str)>) -> bool {
    static ITEM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(?:([•▪◦●‣])|\((\d{1,4})\)|(\d{1,4})([.)]))").unwrap());
    let mut previous: Vec<(f64, f64, &str, u32)> = vec![];
    for (x, y, em, text) in rows {
        let Some(m) = ITEM.captures(text) else {
            continue;
        };
        if text.chars().filter(|&c| ucd::is_alpha(c)).take(4).count() < 4 {
            continue;
        }
        if m.get(4).is_some()
            && text[m[0].len()..]
                .chars()
                .next()
                .is_some_and(|c| c == '.' || ucd::is_decimal(c))
        {
            continue;
        }
        let kind = if m.get(1).is_some() {
            "bullet"
        } else if m.get(2).is_some() {
            "()"
        } else {
            m.get(4).unwrap().as_str()
        };
        let number = m
            .get(2)
            .or_else(|| m.get(3))
            .map(|s| {
                s.as_str()
                    .chars()
                    .fold(0, |n, c| n * 10 + ucd::decimal_value(c).unwrap_or_default())
            })
            .unwrap_or(0);
        if previous.iter().any(|&(l, t, k, n)| {
            k == kind
                && (kind == "bullet" || number == n + 1)
                && (x - l).abs() <= 0.6 * em
                && y - t >= 0.75 * em
        }) {
            return true;
        }
        previous.push((x, y, kind, number))
    }
    false
}
/// 在单栏中排除连续列表、目录、独立标题和有多处明确分段证据的整页长标签。
fn lane(rows: &[&Line], height: f64) -> Option<&'static str> {
    static LEADER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:\.{4,}|…{2,}|·{4,})\s*\d+\s*$").unwrap());
    static HEADING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:Chapter\s+\d+\b|\d+(?:\.\d+)+\s+\S)").unwrap());
    if stacked(rows.iter().map(|r| (r.b[0], r.y, r.em, r.text.as_str()))) {
        return Some("stacked_list_items");
    }
    if rows
        .iter()
        .filter(|r| LEADER.is_match(&r.text))
        .take(3)
        .count()
        >= 3
    {
        return Some("toc_dot_leaders");
    }
    if rows.len() < 4 {
        return None;
    }
    let em = median(rows.iter().map(|r| r.em).collect());
    let steps = rows
        .windows(2)
        .map(|p| p[1].y - p[0].y)
        .filter(|&s| s > 0.5 * em)
        .collect::<Vec<_>>();
    if steps.is_empty() {
        return None;
    }
    let step = median(steps);
    let body = rows
        .iter()
        .map(|r| {
            !r.bold
                && r.em < 1.15 * em
                && r.text.chars().filter(|&c| ucd::is_alpha(c)).take(4).count() >= 4
        })
        .collect::<Vec<_>>();
    if body.iter().filter(|&&x| x).count() >= 3 {
        for (i, p) in rows.windows(2).enumerate() {
            let r = p[0];
            let d = p[1].y - r.y;
            if body[i + 1]
                && r.text.chars().any(ucd::is_alpha)
                && d >= 0.75 * em
                && (r.bold || r.em >= 1.15 * em || HEADING.is_match(&r.text) && d >= 1.25 * step)
            {
                return Some("standalone_heading");
            }
        }
    }
    if rows.len() < 6 || rows.last()?.b[3] - rows[0].b[1] < 0.25 * height {
        return None;
    }
    let left = rows.iter().map(|r| r.b[0]).fold(f64::INFINITY, f64::min);
    let width = rows
        .iter()
        .map(|r| r.b[2])
        .fold(f64::NEG_INFINITY, f64::max)
        - left;
    let mut breaks = 0;
    for (i, p) in rows.windows(2).enumerate() {
        if !body[i] || !body[i + 1] {
            continue;
        }
        let (a, b) = (p[0], p[1]);
        let gap = b.y - a.y;
        let start =
            b.text.chars().next().is_some_and(|c| {
                ucd::is_upper(c) || ucd::is_digit(c) || ('㐀'..='鿿').contains(&c)
            }) || b.b[0] - left >= 0.6 * em;
        if gap >= 1.65 * step
            || a.b[2] - a.b[0] <= 0.78 * width
                && a.text.ends_with(['.', '。', '!', '！', '?', '？'])
                && (start || gap >= 1.25 * step)
        {
            breaks += 1
        }
    }
    (breaks >= 2).then_some("repeated_paragraph_gaps")
}
/// 先按横向连通域分栏，再在每一栏内按基线排序判别。
pub(super) fn collapse(lines: &[Line], height: f64) -> Option<&'static str> {
    let mut ordered = lines.iter().collect::<Vec<_>>();
    ordered.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
    let mut right = f64::NEG_INFINITY;
    let mut lanes: Vec<Vec<&Line>> = vec![];
    for r in ordered {
        if r.b[0] >= right {
            lanes.push(vec![]);
            right = r.b[2]
        }
        lanes.last_mut()?.push(r);
        right = right.max(r.b[2])
    }
    for v in &mut lanes {
        v.sort_by(|a, b| a.y.total_cmp(&b.y));
        if let Some(reason) = lane(v, height) {
            return Some(reason);
        }
    }
    None
}

pub(super) struct Piece<'a> {
    pub content: Spans,
    pub members: Vec<Object>,
    pub lines: &'a [Line],
}
/// 长段落需有一致的行距和显著的额外换段距离，且物理文字与语义文字逐字相同才能切片。
pub(super) fn split<'a>(
    lines: &'a [Line],
    content: &[Value],
    members: &[&Object],
) -> R<Vec<Piece<'a>>> {
    let steps = lines
        .windows(2)
        .map(|p| p[1].y - p[0].y)
        .collect::<Vec<_>>();
    if steps.len() < 3 || steps.iter().any(|&x| x <= 0.) {
        return Ok(vec![]);
    }
    let pitch = median(steps.clone());
    if steps
        .iter()
        .filter(|&&x| (x - pitch).abs() <= 0.1 * pitch)
        .count()
        < 2
    {
        return Ok(vec![]);
    }
    let left = lines.iter().map(|r| r.b[0]).fold(f64::INFINITY, f64::min);
    let mut cuts = vec![0];
    for (i, p) in lines.windows(2).enumerate() {
        if steps[i] >= 1.75 * pitch
            && p[0].text.ends_with(['.', '!', '?'])
            && p[1].text.chars().next().is_some_and(ucd::is_upper)
            && p.iter().all(|r| (r.b[0] - left).abs() <= 0.35 * p[1].em)
        {
            cuts.push(i + 1)
        }
    }
    if cuts.len() == 1 {
        return Ok(vec![]);
    }
    cuts.push(lines.len());
    let text = inline_span_plain_text(content);
    let offsets = text
        .chars()
        .enumerate()
        .filter_map(|(i, c)| (!is_space(c)).then_some(i))
        .collect::<Vec<_>>();
    let mut compact = String::new();
    let mut starts = vec![0];
    for line in lines {
        let value = line
            .text
            .chars()
            .filter(|&c| !is_space(c))
            .collect::<String>();
        starts.push(starts.last().unwrap() + value.chars().count());
        compact.push_str(&value)
    }
    let glyphs = members
        .iter()
        .flat_map(|v| &v.chars)
        .filter(|c| visible(c))
        .collect::<Vec<_>>();
    if !compact.chars().eq(text.chars().filter(|&c| !is_space(c)))
        || glyphs.iter().any(|c| c.text.chars().count() != 1)
        || glyphs.windows(2).any(|p| p[0].char_idx >= p[1].char_idx)
        || glyphs.iter().map(|c| c.text.as_str()).collect::<String>() != compact
    {
        return Ok(vec![]);
    }
    let mut groups = vec![];
    for p in cuts.windows(2) {
        let (first, last) = (starts[p[0]], starts[p[1]]);
        if first >= last {
            return Ok(vec![]);
        }
        let content = slice(content, offsets[first], offsets[last - 1] + 1)?;
        let range = glyphs[first].char_idx..=glyphs[last - 1].char_idx;
        let mut selected = vec![];
        for &obj in members {
            let mut item = obj.clone();
            item.chars.retain(|c| range.contains(&c.char_idx));
            let b = item
                .chars
                .iter()
                .filter(|c| visible(c))
                .map(ink)
                .reduce(geo::union_pair);
            if b.is_none() {
                continue;
            }
            if item.chars.len() != obj.chars.len() {
                item.bbox = b;
                item.raw_indices = item.chars.iter().map(|c| c.char_idx).collect()
            }
            selected.push(item)
        }
        if selected.is_empty() {
            return Ok(vec![]);
        }
        groups.push(Piece {
            content,
            members: selected,
            lines: &lines[p[0]..p[1]],
        })
    }
    Ok(groups)
}
