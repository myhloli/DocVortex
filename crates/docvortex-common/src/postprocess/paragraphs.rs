//! 利用文本边界和原始行框标记跨栏、跨页延续，不改写段落正文。
use super::raw::*;
use crate::unicode::{is_digit, is_space, is_upper};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

type Rect = [i32; 4];

/// 校验归一化坐标，按偶数舍入到千分位并拒绝退化框。
fn rect(v: &Value) -> Option<Rect> {
    let a = arr(v);
    if a.len() != 4 {
        return None;
    }
    let mut out = [0; 4];
    for (dest, n) in out.iter_mut().zip(a) {
        let value = n
            .as_f64()
            .or_else(|| n.as_str()?.trim().parse().ok())
            .or_else(|| n.as_bool().map(|v| u8::from(v) as f64))?;
        if !(0.0..=1.0).contains(&value) {
            return None;
        }
        *dest = (value * 1000.).round_ties_even() as i32;
    }
    (out[2] > out[0] && out[3] > out[1]).then_some(out)
}
/// 同一块的所有行都必须可用，不能跳过错误行计算。
fn lines(b: &Value) -> Vec<Rect> {
    arr(&b["lines"])
        .iter()
        .map(|v| rect(&v["bbox"]))
        .collect::<Option<_>>()
        .unwrap_or_default()
}
/// 取某一坐标轴的范围长度，0 为水平方向。
fn size(r: Rect, axis: usize) -> i32 {
    r[axis + 2] - r[axis]
}
/// 竖排要求超过八成行的高宽比严格大于二。
fn vertical(lines: &[Rect]) -> bool {
    lines
        .iter()
        .filter(|&&r| size(r, 1) > 2 * size(r, 0))
        .count()
        * 5
        > lines.len() * 4
}
/// 输入均为有效行，直接对整数端点求并集。
fn bounds(lines: &[Rect]) -> Rect {
    lines.iter().fold(lines[0], |a, b| {
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]
    })
}
/// 将正文提取与可见行内文本接口统一。
fn content(b: &Value) -> String {
    if !b["content"].is_array() {
        return String::new();
    }
    text(b).trim_matches(is_space).to_string()
}
/// 排除明显的新项目符号和编号。
fn starts_item(s: &str) -> bool {
    static ITEM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:[-*+•●○▪▫◦‣⁃–—](?:\s|$)|[（(]?(?:\d+|[A-Za-z]|[IVXLCDMivxlcdm]+)[.．、)）]|[\[［]\d+[\]］]|[一二三四五六七八九十百]+[、.．)）]|[①-⑳])").unwrap()
    });
    ITEM.is_match(s)
}
/// 读取首行缩进的正文证据，后续行必须对齐且首行不能过短。
fn indented(b: &Value) -> bool {
    if kind(b) != "text" || !b["_reference_start"].is_null() || rect(&b["bbox"]).is_none() {
        return false;
    }
    let lines = lines(b);
    if lines.len() < 2 || vertical(&lines) {
        return false;
    }
    let s = content(b);
    if s.is_empty() || starts_item(&s) {
        return false;
    }
    let first = lines[0];
    let h = size(first, 1);
    let left = bounds(&lines[1..])[0];
    bounds(&lines)[2] - first[2] < h
        && 2 * (first[0] - left) >= h
        && lines[1..]
            .iter()
            .all(|&line| 2 * (line[0] - left).abs() < size(line, 1))
}
/// 括号、引号、冒号和分号始终是边界。可信换栏只放宽普通句末和大写字母。
fn boundary(current: &str, previous: &str, reference: bool, relaxed: bool) -> bool {
    if previous.is_empty()
        || current.is_empty()
        || previous.ends_with([')', '）', '"', '”', ':', '：', ';', '；'])
    {
        return false;
    }
    if !relaxed && previous.ends_with(['.', '!', '?', '。', '！', '？']) {
        return false;
    }
    reference || !(current.starts_with(is_digit) || !relaxed && current.starts_with(is_upper))
}
/// 普通文本可跨视觉对象，参考文献只可跨越页面装饰和页面脚注。
fn transparent(b: &Value, reference: bool) -> bool {
    ignored(b) || !reference && matches!(kind(b), "image" | "table" | "chart" | "code")
}
#[derive(Clone, Copy)]
struct Entry<'a> {
    page: i64,
    position: (usize, usize),
    block: &'a Value,
}
/// 遇到列表时只允许延续直属末项，标题、公式及其他语义对象均终止搜索。
fn previous<'a>(all: &[Entry<'a>], i: usize, reference: bool) -> Option<(Entry<'a>, bool)> {
    let current = all[i].block;
    let mut prev = all[..i]
        .iter()
        .rev()
        .copied()
        .find(|e| !transparent(e.block, reference))?;
    if kind(prev.block) == kind(current) {
        return Some((prev, false));
    }
    if !reference
        && kind(prev.block) == "list"
        && prev.block["sub_type"] == "text"
        && !starts_item(&content(current))
    {
        prev.block = arr(&prev.block["content"])
            .last()
            .filter(|b| kind(b) == "text")?;
        return Some((prev, true));
    }
    None
}
/// 在本页同方向后继中最多取五行，至少三行同厚度且起点接近才接受其证据。
fn aligned(
    following: &[Entry<'_>],
    current: Entry<'_>,
    line: Rect,
    axis: usize,
    reference: bool,
) -> Vec<Rect> {
    let thickness = size(line, 1 - axis);
    let mut count = 0;
    let mut out = vec![];
    for e in following {
        if e.page != current.page {
            break;
        }
        if kind(e.block) != kind(current.block) {
            if transparent(e.block, reference) {
                continue;
            }
            break;
        }
        let metrics = lines(e.block);
        if metrics.is_empty() || usize::from(vertical(&metrics)) != axis {
            break;
        }
        for r in metrics {
            let t = size(r, 1 - axis);
            if 2 * t.max(thickness) <= 3 * t.min(thickness)
                && (r[axis] - line[axis]).abs() <= t.max(thickness)
            {
                out.push(r)
            }
            count += 1;
            if count == 5 {
                return out;
            }
        }
    }
    out
}
/// 合并横竖排的共同宽度和对齐条件，末尾按各自阅读方向判断是否回卷。
fn geometry(cur: Rect, prev: Rect, a: &[Rect], b: &[Rect], axis: usize, reference: bool) -> bool {
    let first = a[0];
    let last = b[b.len() - 1];
    let start = bounds(a);
    let end = bounds(b);
    if !reference && 2 * (start[axis] - first[axis]).abs() >= size(first, 1 - axis) {
        return false;
    }
    if (end[axis + 2] - last[axis + 2]).abs() >= size(last, 1 - axis) {
        return false;
    }
    let (w1, w2) = (size(start, axis), size(end, axis));
    if (w1 - w2).abs() >= w1.min(w2) {
        return false;
    }
    if axis == 1 {
        cur[2] > prev[0]
    } else {
        (a.len() > 1 || b.len() > 1) && cur[1] < prev[3]
    }
}
/// 优先使用实测行。多行末尾接单行时仅允许借助同向后继构造临时行宽。
fn can_merge(
    current: Entry<'_>,
    prev: Entry<'_>,
    reference: bool,
    layout: bool,
    following: &[Entry<'_>],
) -> bool {
    let (c, p) = (current.block, prev.block);
    let (Some(cur), Some(prior)) = (rect(&c["bbox"]), rect(&p["bbox"])) else {
        return false;
    };
    let (a, b) = (lines(c), lines(p));
    if a.is_empty() || b.is_empty() || vertical(&a) != vertical(&b) {
        return false;
    }
    let axis = usize::from(vertical(&a));
    let (s, t) = (content(c), content(p));
    let layout = layout
        && axis == 0
        && (current.page != prev.page
            || bounds(&a)[0] >= bounds(&b)[2] && a[0][3] < b[b.len() - 1][1]);
    if boundary(&s, &t, reference, layout && a.len() > 1)
        && geometry(cur, prior, &a, &b, axis, reference)
    {
        return true;
    }
    if a.len() != 1 || b.len() <= 1 {
        return false;
    }
    let peers = aligned(following, current, a[0], axis, reference);
    if peers.len() < 3 {
        return false;
    }
    let mut line = a[0];
    let mut starts: Vec<_> = peers.iter().map(|r| r[0]).collect();
    starts.sort_unstable();
    let middle_twice = starts[starts.len() / 2] + starts[(starts.len() - 1) / 2];
    let relaxed = layout && (line[0] * 2 - middle_twice).abs() < size(line, 1);
    if !boundary(&s, &t, reference, relaxed) {
        return false;
    }
    line[axis + 2] = line[axis + 2].max(bounds(&peers)[axis + 2]);
    geometry(cur, prior, &[line], &b, axis, reference)
}
/// 对普通文本、参考文献和参考列表分别检查前驱关系及同页、邻页约束。
fn continuation(all: &[Entry<'_>], i: usize, has_indent: bool) -> bool {
    let current = all[i];
    let b = current.block;
    let consecutive = |p: i64| p == current.page || p.checked_add(1) == Some(current.page);
    if kind(b) == "list" {
        return b["sub_type"] == "ref_text"
            && all[..i]
                .iter()
                .rev()
                .find(|e| !ignored(e.block))
                .is_some_and(|e| {
                    kind(e.block) == "list"
                        && e.block["sub_type"] == "ref_text"
                        && consecutive(e.page)
                });
    }
    if !matches!(kind(b), "text" | "ref_text")
        || b.get("lines").is_none()
        || b["_reference_start"] == true
        || b["_paragraph_boundary"] == true
    {
        return false;
    }
    let reference = kind(b) == "ref_text";
    let Some((prev, tail)) = previous(all, i, reference) else {
        return false;
    };
    let p = prev.block;
    if p.get("_pdf_structure").is_some() || !consecutive(prev.page) {
        return false;
    }
    if !tail && b["_reference_start"] == false && !p["_reference_start"].is_null() {
        return true;
    }
    let layout = !reference
        && !tail
        && has_indent
        && b["_reference_start"].is_null()
        && p["_reference_start"].is_null();
    can_merge(current, prev, reference, layout, &all[i + 1..])
}
/// 在只读视图中统一推断，再写入顶层标记，清除各层临时行证据和过期嵌套标记。
pub(super) fn merge_para_text_blocks(pages: &mut [Value]) {
    let mut ordered = vec![];
    let mut indents = vec![false; pages.len()];
    for (p, page) in pages.iter().enumerate() {
        let Some(page_idx) = page["page_idx"].as_i64() else {
            continue;
        };
        let blocks = arr(&page["blocks"]);
        indents[p] = blocks.iter().any(indented);
        for (i, b) in blocks.iter().enumerate().filter(|(_, b)| b.is_object()) {
            ordered.push(Entry {
                page: page_idx,
                position: (p, i),
                block: b,
            });
        }
    }
    let links = (0..ordered.len())
        .rev()
        .filter_map(|i| {
            let pos = ordered[i].position;
            continuation(&ordered, i, indents[pos.0]).then_some(pos)
        })
        .collect::<Vec<_>>();
    for page in &mut *pages {
        let valid = page["page_idx"].is_i64();
        if let Some(blocks) = page.get_mut("blocks").and_then(Value::as_array_mut) {
            for b in blocks.iter_mut().filter(|v| v.is_object()) {
                if !matches!(kind(b), "text" | "ref_text") || valid && b.get("lines").is_some() {
                    remove(b, "continues_prev");
                }
                remove(b, "lines");
                if let Some(children) = b.get_mut("content").and_then(Value::as_array_mut) {
                    for child in children {
                        visit(child, |c| {
                            remove(c, "continues_prev");
                            remove(c, "lines");
                        })
                    }
                }
            }
        }
    }
    for (p, i) in links {
        pages[p]["blocks"][i]["continues_prev"] = true.into()
    }
}
/// 供原版单对段落边界测试使用，不引入上下文证据。
#[cfg(test)]
pub(super) fn pair(cur: &Value, prev: &Value, reference: bool) -> bool {
    can_merge(
        Entry {
            page: 1,
            position: (1, 0),
            block: cur,
        },
        Entry {
            page: 0,
            position: (0, 0),
            block: prev,
        },
        reference,
        false,
        &[],
    )
}
