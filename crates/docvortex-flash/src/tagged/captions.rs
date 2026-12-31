//! 只为结构树未给出明确归属且空间证据唯一的图题补充父图，保留原始节点编号。
use super::*;
use crate::annotations;

/// 返回英文或中文图号后的第一个字节，子图可从该位置继续解析。
pub(super) fn prefix(s: &str) -> Option<usize> {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\s*(?:fig(?:ure)?\.?\s*|图\s*)\d+(?:(?:\s*\.\s*|[-–])\d+)*(?:[.．:：]\s+|\s*[:：]\s*)").unwrap()
    });
    Some(NUMBER.find(s)?.end())
}
/// 多个子图标记可共享一行，必须从预期字母开始依次递增。
fn next(s: &str, expected: Option<u32>) -> Option<u32> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\(([a-z])\.?\)").unwrap());
    let s = s.trim_start_matches(is_space);
    if LABEL.find(s)?.start() != 0 {
        return None;
    }
    let mut value = expected;
    for m in LABEL.captures_iter(s) {
        let n = m[1].to_lowercase().chars().next()? as u32;
        if value.is_some_and(|old| old != n) {
            return None;
        }
        value = Some(n + 1)
    }
    value
}
/// 检查子图续行的行高、水平中心和原始行框，不跨栏或跨语义父块。
fn follows(previous: &Value, b: &Value, roles: &Roles) -> bool {
    if b["type"] != "text"
        || truth(&b["angle"])
        || !roles.contains_key(node(b))
        || !parent(b).is_empty()
    {
        return false;
    }
    let (Some(a), Some(c)) = (
        array(&previous["lines"])
            .last()
            .and_then(|v| bbox(&v["bbox"])),
        array(&b["lines"]).first().and_then(|v| bbox(&v["bbox"])),
    ) else {
        return false;
    };
    let h = a[3] - a[1];
    h > 0.
        && c[1] - a[3] >= 0.
        && c[1] - a[3] <= 0.55 * h
        && (c[3] - c[1] - h).abs() <= 0.12 * h
        && (a[0] + a[2] - c[0] - c[2]).abs() <= 0.1 * (a[2] - a[0])
        && overlap_x(a, c) >= 0.9
}
/// 作者未明确链接的图题使用单独的推断关系，供后处理审计。
fn bind(b: &mut Value, id: &str) {
    b["type"] = "image_caption".into();
    b[KEY]["inferred_visual_parent"] = id.into()
}
/// 在修复顺序后的连续行中附加子图说明。
pub(super) fn reordered(blocks: &mut [Value], pairs: &[(usize, usize)], roles: &Roles) {
    for &(fig, lead) in pairs {
        let id = node(&blocks[fig]).to_owned();
        bind(&mut blocks[lead], &id);
        let mut expected = {
            let text = inline_span_plain_text(array(&blocks[lead]["content"]));
            prefix(&text).and_then(|end| next(&text[end..], None))
        };
        for i in lead + 1..blocks.len() {
            if expected.is_none() || !follows(&blocks[i - 1], &blocks[i], roles) {
                break;
            }
            expected = next(
                &inline_span_plain_text(array(&blocks[i]["content"])),
                expected,
            );
            if expected.is_none() {
                break;
            }
            bind(&mut blocks[i], &id);
        }
    }
}
/// 同列相邻且没有竞争图像、并排面板和中间文字时才返回候选图。
fn neighbor(i: usize, role: &str, figures: &[usize], blocks: &[Value]) -> Option<usize> {
    let q = rect(&blocks[i]);
    let h = (q[3] - q[1]).min(0.018);
    let mut options = figures
        .iter()
        .filter_map(|&j| {
            let p = rect(&blocks[j]);
            let gap = (q[1] - p[3]).max(p[1] - q[3]);
            (gap >= 0. && gap <= 2. * h && overlap_x(q, p) >= 0.7).then_some((gap, j))
        })
        .collect::<Vec<_>>();
    options.sort_by(|a, b| a.0.total_cmp(&b.0));
    let &(gap, j) = options.first()?;
    if i.abs_diff(j) != 1 || options.get(1).is_some_and(|v| v.0 - gap <= 0.5 * h) {
        return None;
    }
    let p = rect(&blocks[j]);
    if (q[0] + q[2] - (p[0] + p[2])).abs() > 0.36 * (q[2] - q[0]).max(p[2] - p[0]) {
        return None;
    }
    let below = q[1] >= p[3];
    if role == "P" && !below {
        return None;
    }
    let (top, bottom) = if below { (p[3], q[1]) } else { (q[3], p[1]) };
    let (left, right) = (q[0].max(p[0]), q[2].min(p[2]));
    for (k, b) in blocks.iter().enumerate() {
        if k == i || k == j {
            continue;
        }
        let Some([x, y, u, v]) = bbox(&b["bbox"]) else {
            continue;
        };
        if b["type"] == "image" {
            let d = (x - p[2]).max(p[0] - u);
            if d >= 0.
                && d <= 0.2 * (u - x).min(p[2] - p[0])
                && (y - p[1]).abs().max((v - p[3]).abs()) <= 0.15 * (p[3] - p[1])
            {
                return None;
            }
        }
        if right.min(u) > left.max(x) && bottom.min(v) > top.max(y) {
            return None;
        }
        if matches!(string(&b["type"]), "image" | "table" | "equation" | "code")
            && geo::axis_overlap(p, [x, y, u, v], 1, true) >= 0.5
            && q[2].min(u) - q[0].max(x) > 0.2 * (q[2] - q[0])
        {
            return None;
        }
    }
    Some(j)
}
/// 同一图体、源节点、说明段落均需唯一，已有视觉归属不覆盖。
pub(super) fn orphans(blocks: &mut [Value], roles: &Roles) {
    static START: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\s*(?:fig(?:ure)?[.\s\d]|图\s*\d)").unwrap());
    let figures = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b["type"] == "image" && truth(&b["bbox"]) && b.get(KEY).is_some())
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    if figures.is_empty() {
        return;
    }
    let count = counts(blocks);
    let owned = blocks.iter().map(parent).collect::<HashSet<_>>();
    let mut candidates = HashMap::<&str, Vec<usize>>::new();
    for (i, b) in blocks.iter().enumerate() {
        let Some(role) = roles.get(node(b)) else {
            continue;
        };
        if count[node(b)] != 1 || b["type"] != "text" || !truth(&b["bbox"]) {
            continue;
        }
        let text = inline_span_plain_text(array(&b["content"]));
        if START.is_match(&text)
            && annotations::strong(&text)
            && let Some(j) = neighbor(i, role, &figures, blocks)
        {
            candidates.entry(node(&blocks[j])).or_default().push(i)
        }
    }
    let links = candidates
        .into_iter()
        .filter(|(k, v)| v.len() == 1 && !owned.contains(k) && count[k] == 1)
        .map(|(id, v)| (id.to_owned(), v[0]))
        .collect::<Vec<_>>();
    for (id, i) in links {
        bind(&mut blocks[i], &id)
    }
}
