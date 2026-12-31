//! 已确认的编号伪代码投影。发生脚标归属或基线歧义时直接保留原始空间投影。
use super::*;
type Mark<'a> = (f64, Vec<&'a Char>);
type Run<'a> = Vec<(&'a Char, bool)>;
/// 标题、编号的左右位置、连续整数和控制语句共同确定算法行。
pub(crate) fn labels(content: &str) -> Vec<String> {
    static HEAD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\s*(?:algorithm|算法)\s*\d+\s*[:：.]").unwrap());
    static NUM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^( *)([0-9]{1,4})([.:]?)(?:\s+|$)(.*)").unwrap());
    static CONTROL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:for|while|if|else|return|repeat|until)\b").unwrap());
    if !HEAD.is_match(content) {
        return vec![];
    }
    let mut out = vec![];
    let mut anchor = None;
    let mut previous = None;
    let mut controls = 0;
    for row in content.trim_start().lines().skip(1) {
        let Some(m) = NUM.captures(row) else { continue };
        let digits = m.get(2).unwrap();
        let (a, b) = *anchor.get_or_insert((digits.start(), digits.end()));
        if digits.start() != a && digits.end() != b {
            continue;
        }
        let n = digits.as_str().parse::<i32>().unwrap();
        if previous.is_some_and(|v| v + 1 != n) {
            return vec![];
        }
        previous = Some(n);
        out.push(format!("{}{}", &m[2], &m[3]));
        controls += usize::from(CONTROL.is_match(&m[4]));
    }
    if out.len() >= 3 && controls >= 2 {
        out
    } else {
        vec![]
    }
}
/// 所有字形都有基线后，检查最左窄区内的数字与已识别行号是否逐项一致。
fn markers<'a>(glyphs: &[&'a Char], expected: &[String], em: f64) -> Option<Vec<Mark<'a>>> {
    let left = glyphs
        .iter()
        .map(|c| c.origin.unwrap()[0])
        .min_by(f64::total_cmp)?;
    let mut gutter = glyphs
        .iter()
        .copied()
        .filter(|c| c.origin.unwrap()[0] <= left + 0.9 * em && "0123456789.:".contains(&c.text))
        .collect::<Vec<_>>();
    let y = |c: &Char| round(c.origin.unwrap()[1], 2);
    gutter.sort_by(|a, b| {
        y(a).total_cmp(&y(b))
            .then_with(|| a.origin.unwrap()[0].total_cmp(&b.origin.unwrap()[0]))
    });
    let mut out = vec![];
    for row in gutter.chunk_by(|a, b| y(a) == y(b)) {
        let base = y(row[0]);
        if glyphs.iter().any(|c| {
            (c.origin.unwrap()[1] - base).abs() <= 0.05 * em
                && c.origin.unwrap()[0] > row.last().unwrap().bbox.0[2]
        }) {
            if row.iter().map(|c| c.text.as_str()).collect::<String>()
                != *expected.get(out.len())?
            {
                return None;
            }
            out.push((base, row.to_vec()))
        }
    }
    (out.len() == expected.len()
        && out
            .windows(2)
            .all(|p| (0.9 * em..=2.5 * em).contains(&(p[1].0 - p[0].0))))
    .then_some(out)
}
/// 按四舍五入后的排印值计数，次数相同保留先出现的值。
fn dominant(values: impl Iterator<Item = f64>) -> Option<f64> {
    mode(values.map(|x| round(x, 2).to_bits())).map(|v| f64::from_bits(v.0))
}
/// 以行号为锚选择最近基线，过高的括号或两条候选基线等距时回退。
fn group<'a>(glyphs: &[&'a Char], markers: &[Mark], em: f64) -> Option<(f64, Vec<Run<'a>>)> {
    let used = markers
        .iter()
        .flat_map(|m| &m.1)
        .map(|g| g.char_idx)
        .collect::<BTreeSet<_>>();
    let mut rows = vec![vec![]; markers.len() + 1];
    for &g in glyphs {
        if used.contains(&g.char_idx) {
            continue;
        }
        let (y, tall) = if matches!(g.text.as_str(), "(" | ")")
            && let Some(b) = g.tight_bbox.flatten()
            && height(b) >= 1.05 * em
        {
            if height(b) > 1.55 * em {
                return None;
            }
            (geo::center(b)[1] + 0.24 * em, true)
        } else {
            (g.origin?[1], false)
        };
        if y < markers[0].0 - 0.7 * em {
            rows[0].push((g, tall));
            continue;
        }
        let i = markers.partition_point(|m| m.0 < y);
        let mut opts = (i.saturating_sub(2)..(i + 2).min(markers.len()))
            .map(|i| ((markers[i].0 - y).abs(), i))
            .collect::<Vec<_>>();
        opts.sort_by(|a, b| a.0.total_cmp(&b.0));
        if opts[0].0 > 0.52 * em || opts[1].0 - opts[0].0 < 0.13 * em {
            return None;
        }
        rows[1 + opts[0].1].push((g, tall))
    }
    if rows.iter().any(Vec::is_empty) {
        return None;
    }
    Some((
        dominant(rows[0].iter().map(|v| v.0.origin.unwrap()[1]))?,
        rows,
    ))
}
/// 只将相邻的小号上下标附着到前一个字母数字，保留真实撇号与成对的大括号字形。
fn project_row(row: &mut Run, base: f64, em: f64) -> Option<(String, f64, bool)> {
    let mut body = vec![];
    let mut scripts = vec![];
    let mut tall = vec![];
    row.sort_by(|a, b| {
        a.0.origin.unwrap()[0]
            .total_cmp(&b.0.origin.unwrap()[0])
            .then_with(|| a.0.char_idx.cmp(&b.0.char_idx))
    });
    for &(g, high) in row.iter() {
        let s = g.text.as_str();
        let d = g.origin?[1] - base;
        if s.chars()
            .any(|c| matches!(c, '\'' | '"' | '\u{60}' | '�') || c < ' ')
        {
            return None;
        }
        if high {
            tall.push(s)
        }
        if high || d.abs() <= 0.09 * em {
            body.push(g);
            continue;
        }
        if d.abs() > 0.47 * em || g.font.size > 0.84 * em {
            return None;
        }
        let k = if d < 0. && s == "′" {
            0
        } else if s.chars().all(|c| alnum(c) || matches!(c, '_' | ',')) {
            if d > 0. { 2 } else { 1 }
        } else {
            return None;
        };
        scripts.push((g, k))
    }
    if body.is_empty() || !tall.is_empty() && tall != ["(", ")"] {
        return None;
    }
    let mut pending = vec![[Vec::new(), vec![], vec![]]; body.len()];
    for &(g, k) in &scripts {
        let x = g.origin?[0];
        let parent = body
            .partition_point(|b| b.origin.unwrap()[0] < x)
            .checked_sub(1)?;
        if !body[parent].text.chars().all(alnum) {
            return None;
        }
        let parts = &mut pending[parent][k];
        let previous = parts.last().copied().unwrap_or(body[parent]);
        if !(-0.24 * em..=0.31 * em).contains(&(x - previous.bbox.0[2])) {
            return None;
        }
        parts.push(g)
    }
    let mut out = String::new();
    let mut end = 0.;
    let mut prev = "";
    let separator = |v: &str| v.chars().count() == 1 && ",;:+-<>≤≥∈←→=−".contains(v);
    for (g, parts) in body.iter().zip(pending) {
        let v = g.text.as_str();
        let threshold = if separator(v) || separator(prev) {
            0.18
        } else {
            0.23
        };
        if !out.is_empty()
            && g.origin?[0] - end >= threshold * em
            && !",;:)]}".contains(v)
            && !"([{.".contains(prev)
        {
            out.push(' ')
        }
        out.push_str(v);
        end = g.bbox.0[2];
        for (k, chars) in parts.iter().enumerate() {
            if chars.is_empty() {
                continue;
            }
            if k > 0 {
                out.push_str(if k == 1 { "^{" } else { "_{" })
            }
            for c in chars {
                out.push_str(&c.text);
                end = end.max(c.bbox.0[2])
            }
            if k > 0 {
                out.push('}')
            }
        }
        prev = v;
    }
    Some((
        out,
        body[0].origin?[0],
        !scripts.is_empty() || !tall.is_empty(),
    ))
}
/// 基线和首列都验证成功后才按稳定缩进重建跨行文字，最终再核对行号序列。
pub(crate) fn project(chars: &[Char], bbox: Box4, angle: i32, content: &str) -> Option<String> {
    if angle != 0 {
        return None;
    }
    let expected = labels(content);
    if expected.is_empty() {
        return None;
    }
    let glyphs = selected(chars, bbox, None)
        .into_iter()
        .map(|v| v.0)
        .filter(|c| !c.text.trim().is_empty())
        .collect::<Vec<_>>();
    let mut seen = BTreeSet::new();
    if glyphs
        .iter()
        .any(|g| g.origin.is_none() || g.is_generated == Some(true) || !seen.insert(g.char_idx))
    {
        return None;
    }
    let em = dominant(glyphs.iter().map(|g| g.font.size))?;
    if em <= 0. {
        return None;
    }
    let marks = markers(&glyphs, &expected, em)?;
    let (y, mut groups) = group(&glyphs, &marks, em)?;
    let rows = groups
        .iter_mut()
        .zip(std::iter::once(y).chain(marks.iter().map(|m| m.0)))
        .map(|(row, base)| project_row(row, base, em))
        .collect::<Option<Vec<_>>>()?;
    if content.trim().lines().count() == rows.len() && !rows.iter().any(|v| v.2) {
        return None;
    }
    let mut starts = rows[1..].iter().map(|r| round(r.1, 2)).collect::<Vec<_>>();
    starts.sort_by(f64::total_cmp);
    starts.dedup();
    let gaps = starts
        .windows(2)
        .map(|p| p[1] - p[0])
        .filter(|&v| v > 0.7 * em)
        .collect::<Vec<_>>();
    let pitch = if gaps.is_empty() { em } else { median(gaps) };
    let w = expected.iter().map(String::len).max()?;
    let left = regions::spread(marks.iter().map(|m| m.1[0].origin.unwrap()[0]))
        < regions::spread(marks.iter().map(|m| m.1.last().unwrap().bbox.0[2]));
    let mut out = rows[0].0.clone();
    for (label, row) in expected.iter().zip(&rows[1..]) {
        let level = (row.1 - starts[0]) / pitch;
        if (level - level.round_ties_even()).abs() > 0.12 {
            return None;
        }
        let padding = level.round_ties_even() as usize;
        out.push('\n');
        out.push_str(&if left {
            format!("{label:<w$}")
        } else {
            format!("{label:>w$}")
        });
        out.push(' ');
        out.try_reserve(padding.checked_mul(2)?).ok()?;
        for _ in 0..padding {
            out.push_str("  ")
        }
        out.push_str(&row.0)
    }
    (labels(&out) == expected).then_some(out)
}
