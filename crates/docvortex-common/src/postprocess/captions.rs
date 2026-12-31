//! 表题候选只在邻接方向和几何关系均满足时提升。所有计算沿用原模型索引。
use super::{raw::*, visual::visual_type};
use crate::{content::table::rules::is_table_continuation_text, unicode::is_space};
use docvortex_schema::BBox;
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;

static ENGLISH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
    r"^(?i:table|tab\.?)(?:\s*(?P<colon>[:：])|\s+(?:\d+[A-Z]?(?:[.\-]\d+[A-Z]?)*|",
    r"[IVXLCDM]+(?:[.\-]\d+[A-Z]?)*|[A-Z](?:[.\-]?\d+[A-Z]?(?:[.\-]\d+[A-Z]?)*)?)(?P<boundary>$|[\s:：.\-—]))"
)).unwrap()
});

/// 匹配中文、罗马数字或附录表号开头的标题。
pub(super) fn table_prefix(s: &str) -> bool {
    static CHINESE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^表(?:\s*[\d一二三四五六七八九十百千IVXLCDM]+|\s+\S|[:：])").unwrap()
    });
    let s = s.trim_matches(is_space);
    CHINESE.is_match(s) || ENGLISH.is_match(s)
}
/// 判断是否存在明确脚注标志，避免把来源等注释当成副标题。
pub(super) fn likely_footnote(s: &str) -> bool {
    static NOTES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:(?:注|备注|附注|说明|资料来源|数据来源|信息来源|来源|notes?|(?:data\s+)?sources?)\s*[\d一二三四五六七八九十①-⑩]?\s*[:：.、)]|[*†‡※]|\(\d+\)|（\d+）|[①-⑩]|\d+[.、)])").unwrap()
    });
    NOTES.is_match(s.trim_matches(is_space))
}
/// 单位说明只接受一行短文本，且不含明确脚注或句末标记。
pub(super) fn unit_line(s: &str) -> bool {
    static UNIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)(?:(?:金额|货币|数量)?单位|units?)\s*[:：]").unwrap());
    let s = s.trim_matches(is_space);
    !s.is_empty()
        && s.chars().count() <= 40
        && !s.contains('\n')
        && !s.ends_with('。')
        && !likely_footnote(s)
        && UNIT.is_match(s)
}
/// 无坐标表题还需排除英文正文引用和多句段落。
fn flow_title(b: &Value) -> bool {
    static SENTENCE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!?]\s+[A-Z]").unwrap());
    match kind(b) {
        "caption" | "table_caption" => return true,
        "text" => {}
        _ => return false,
    }
    let visible = text(b);
    let s = visible.trim_matches(is_space);
    if !table_prefix(s) || s.contains(['\n', '。']) || s.ends_with([':', '：']) {
        return false;
    }
    let Some(prefix) = ENGLISH.captures(s) else {
        return true;
    };
    let end = prefix
        .name("boundary")
        .map(|b| b.start())
        .unwrap_or(prefix[0].len());
    let mut rest = s[end..].trim_start_matches(is_space);
    if let Some(t) = rest.strip_prefix([':', '：', '.', '-', '—']) {
        rest = t.trim_start_matches(is_space)
    } else if prefix.name("colon").is_none() && rest.starts_with(|c: char| c.is_ascii_lowercase()) {
        return false;
    }
    !SENTENCE.is_match(rest)
}
/// 从表格上方读取完整标题和可选单位行，避免夺取其他视觉主体的题注。
fn title_start(blocks: &[Value], pos: usize) -> Option<usize> {
    let above = blocks.get(pos.checked_sub(1)?)?;
    let start = if flow_title(above) {
        pos - 1
    } else if pos >= 2
        && kind(above) == "text"
        && unit_line(&text(above))
        && flow_title(&blocks[pos - 2])
    {
        pos - 2
    } else {
        return None;
    };
    if kind(&blocks[start]) == "caption"
        && start > 0
        && visual_type(&blocks[start - 1]).is_some_and(|v| v != "table")
    {
        return None;
    }
    Some(start)
}
/// 表格串只选一种题注方向，图片与图表按紧邻下方的图号识别。
pub(super) fn flow_captions(blocks: &mut [Value]) {
    let tables: Vec<_> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (kind(b) == "table_body").then_some(i))
        .collect();
    let starts: Vec<_> = tables.iter().map(|&i| title_start(blocks, i)).collect();
    let mut first = 0;
    for (last, &pos) in tables.iter().enumerate() {
        if starts.get(last + 1) == Some(&Some(pos + 1)) {
            continue;
        }
        let has_unit = (first..=last).any(|i| starts[i].is_some_and(|s| s + 2 == tables[i]));
        let below =
            starts[first].is_none() && !has_unit && blocks.get(pos + 1).is_some_and(flow_title);
        for i in first..=last {
            let p = tables[i];
            let range = if below {
                p + 1..p + 2
            } else if let Some(start) = starts[i] {
                start..p
            } else {
                continue;
            };
            for b in &mut blocks[range] {
                if kind(b) == "text" {
                    b["type"] = "caption".into()
                }
            }
        }
        first = last + 1;
    }
    for i in 1..blocks.len() {
        let k = kind(&blocks[i - 1]);
        if matches!(k, "image_body" | "chart_body") && kind(&blocks[i]) == "text" {
            let s = text(&blocks[i]).trim_matches(is_space).to_lowercase();
            if s.starts_with('图')
                || s.starts_with("fig")
                || k == "chart_body" && s.starts_with("chart")
            {
                blocks[i]["type"] = "caption".into()
            }
        }
    }
}
/// 取得原生分析已经明确的题注目标范围。
pub(super) fn native_target(b: &Value) -> Option<BBox> {
    raw_bbox(&b["_native_annotation_parent_bbox"]).map(scale_bbox)
}
/// 允许浮点换算产生的小数尾差，四边均需一致。
pub(super) fn matches_target(b: &Value, target: BBox) -> bool {
    bbox(b)
        .iter()
        .zip(target)
        .all(|(v, w)| (v - w).abs() <= 1e-6)
}
/// 尊重已绑定到其他主体的脚注。
fn other_parent(b: &Value, parent: &Value) -> bool {
    kind(b) == "footnote" && native_target(b).is_some_and(|t| !matches_target(parent, t))
}
/// 跨行题注必须与至少一个表格在水平方向相近。
pub(super) fn near(b: &Value, table: &Value) -> bool {
    let [l, _, r, _] = bbox(table);
    let tol = 12f64.max((r - l).max(1.) * 0.03);
    let a = bbox(b);
    a[2] >= l - tol && a[0] <= r + tol
}
/// 无行级数据时保守按单行内容判定。
fn single(b: &Value) -> bool {
    arr(&b["lines"]).len() <= 1
}
/// 在千分位空间内计算有效行高。
pub(super) fn height(b: BBox) -> f64 {
    (b[3] - b[1]).max(1.)
}
/// 题注与主体间容许一个半行高的间隔。
pub(super) fn gap(h: f64) -> f64 {
    (h * 1.5).max(12.)
}
/// 吸收轻微压线的说明文本。
pub(super) fn overlap(h: f64) -> f64 {
    (h * 0.3).max(2.)
}
/// 按纵向重叠比例或中心距离判定同一题注行。
pub(super) fn same_line(a: BBox, b: BBox) -> bool {
    let (h, k) = (height(a), height(b));
    (a[3].min(b[3]) - a[1].max(b[1])) / h.min(k) >= 0.6
        || ((a[1] + a[3]) / 2. - (b[1] + b[3]) / 2.).abs() <= h.max(k) * 0.5
}
/// 页首续表标识需连续、靠近表格且无中间障碍。
pub(super) fn leading_continuations(blocks: &mut [Value]) {
    let mut effective = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| !ignored(b))
        .peekable();
    let mut leading = vec![];
    while let Some((i, _)) = effective.next_if(|(_, b)| {
        matches!(kind(b), "text" | "footnote") && single(b) && is_table_continuation_text(&text(b))
    }) {
        leading.push(i)
    }
    let Some((_, table)) = effective.next().filter(|(_, b)| kind(b) == "table_body") else {
        return;
    };
    let mut top = bbox(table)[1];
    let mut max_h = 1f64;
    for &i in leading.iter().rev() {
        let a = bbox(&blocks[i]);
        let h = height(a);
        max_h = max_h.max(h);
        if !near(&blocks[i], table) || !(-overlap(h)..=gap(max_h)).contains(&(top - a[3])) {
            return;
        }
        top = a[1]
    }
    for i in leading {
        blocks[i]["type"] = "caption".into()
    }
}
/// 在表格和章节标题之间回溯，返回自上而下的连续题注候选序列。
pub(super) fn stacked(table: &Value, blocks: &[Value]) -> Vec<usize> {
    let mut next_top = bbox(table)[1];
    let mut candidates = vec![];
    for (i, b) in blocks.iter().enumerate() {
        let barrier = matches!(
            kind(b),
            "table" | "table_body" | "doc_title" | "paragraph_title"
        );
        if !barrier && !matches!(kind(b), "caption" | "text" | "footnote") {
            continue;
        }
        let [_, top, _, bottom] = bbox(b);
        let above = if barrier {
            top < next_top && bottom <= next_top + 2.
        } else {
            (top + bottom) / 2. < next_top && bottom <= next_top + overlap(bottom - top)
        };
        if above && near(b, table) {
            candidates.push((i, top, bottom, barrier, index(b)))
        }
    }
    candidates.sort_by(|a, b| b.1.total_cmp(&a.1).then(b.4.cmp(&a.4)));
    let mut output = vec![];
    let mut max_h = 1f64;
    for (i, top, bottom, barrier, _) in candidates {
        let h = (bottom - top).max(1.);
        max_h = max_h.max(h);
        if barrier
            || (top + bottom) / 2. >= next_top
            || !(-overlap(h)..=gap(max_h)).contains(&(next_top - bottom))
        {
            break;
        }
        output.push(i);
        next_top = top;
    }
    output.reverse();
    output
}
/// 依据上方空隙、居中和靠右对齐，区分表格单位行和上一个表的脚注。
fn separated(bottom: &Value, table: &Value, blocks: &[Value]) -> bool {
    let a = bbox(bottom);
    let t = bbox(table);
    let h = height(a);
    let lower_gap = (t[1] - a[3]).max(0.);
    if lower_gap > 8f64.max(h * 0.8) {
        return false;
    }
    let mut upper = None;
    let mut best = f64::NEG_INFINITY;
    for b in blocks {
        if std::ptr::eq(b, bottom) || std::ptr::eq(b, table) || ignored(b) {
            continue;
        }
        let u = bbox(b);
        if (u[1] + u[3]) / 2. < a[1] && u[3] <= a[1] + overlap(h) && near(b, table) && u[3] > best {
            upper = Some(b);
            best = u[3]
        }
    }
    let Some(upper) = upper else { return false };
    if (a[1] - best).max(0.) > (lower_gap * 2.).max(h * 0.6) {
        return true;
    }
    let w = (t[2] - t[0]).max(1.);
    let center = (t[0] + t[2]) / 2.;
    let centered = ((a[0] + a[2]) / 2. - center).abs() <= w * 0.12;
    let right = (a[2] - t[2]).abs() <= w * 0.08 && a[0] > center;
    kind(upper) == "footnote"
        && lower_gap <= 6f64.max(h * 0.5)
        && a[0] - bbox(upper)[0] >= w * 0.15
        && (centered || right)
}
/// 分别检查同一行、垂直堆叠和被误判为脚注的孤立题注。
pub(super) fn positioned_captions(blocks: &mut [Value]) {
    let effective = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (!ignored(b)).then_some(i))
        .collect::<Vec<_>>();
    for w in effective.windows(3) {
        let (prev, b, next) = (&blocks[w[0]], &blocks[w[1]], &blocks[w[2]]);
        if kind(prev) != "caption"
            || !matches!(kind(b), "text" | "footnote")
            || visual_type(next).is_none()
            || other_parent(b, next)
        {
            continue;
        }
        let (a, c) = (bbox(prev), bbox(b));
        if same_line(a, c)
            && (0.0..=gap(height(a).max(height(c)))).contains(&(bbox(next)[1] - a[3].max(c[3])))
        {
            blocks[w[1]]["type"] = "caption".into()
        }
    }
    let tables: Vec<_> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (kind(b) == "table_body").then_some(i))
        .collect();
    for &i in &tables {
        let group = stacked(&blocks[i], blocks);
        if let Some(p) = group.iter().rposition(|&j| kind(&blocks[j]) == "caption") {
            for &j in &group[p + 1..] {
                let b = &blocks[j];
                if matches!(kind(b), "text" | "footnote")
                    && single(b)
                    && !other_parent(b, &blocks[i])
                {
                    blocks[j]["type"] = "caption".into()
                }
            }
        }
    }
    if !blocks.iter().any(|b| kind(b) == "footnote") {
        return;
    }
    for i in tables {
        let group = stacked(&blocks[i], blocks);
        let Some((&last, rest)) = group.split_last() else {
            continue;
        };
        let b = &blocks[last];
        if group.iter().any(|&j| kind(&blocks[j]) == "caption")
            || kind(b) != "footnote"
            || !single(b)
            || other_parent(b, &blocks[i])
        {
            continue;
        }
        let s = text(b);
        let unit = unit_line(&s);
        if unit || table_prefix(&s) {
            blocks[last]["type"] = "caption".into();
            if unit && let Some(&j) = rest.last() {
                let above = &blocks[j];
                if kind(above) == "footnote"
                    && single(above)
                    && !other_parent(above, &blocks[i])
                    && table_prefix(&text(above))
                {
                    blocks[j]["type"] = "caption".into()
                }
            }
        } else if !likely_footnote(&s)
            && !s.trim_matches(is_space).ends_with(['。', '.'])
            && separated(b, &blocks[i], blocks)
        {
            blocks[last]["type"] = "caption".into()
        }
    }
}
