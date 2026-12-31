//! Office 标题编号和目录引用，以及流式、版式列表的不同归组语义。
use super::{raw::*, visual::child_role};
use crate::{
    content::{inline::slice_inline_spans, spans::text_spans},
    geometry::calculate_overlap_area_in_bbox1_area_ratio,
    unicode::is_space,
};
use docvortex_schema::{Result, inline_text, parse_inline_spans};
use num_bigint::BigUint;
use regex::Regex;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::LazyLock};

/// 段落标题限制在 2 至 6 级，拒绝布尔值充当层级。
pub(super) fn title_level(b: &Value) -> usize {
    b["level"].as_i64().unwrap_or(2).clamp(2, 6) as usize
}

/// 按整篇的标题顺序推进编号，显式编号只在深度匹配时重置计数器。
pub(super) fn office_titles(pages: &mut [Vec<Value>]) {
    static NUMBER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(\d+(?:\.\d+)*)\b").unwrap());
    let mut counters: Vec<BigUint> = vec![];
    for b in pages
        .iter_mut()
        .flatten()
        .filter(|b| kind(b) == "paragraph_title")
    {
        let level = title_level(b);
        b["level"] = level.into();
        let depth = level - 1;
        let numbered = remove(b, "is_numbered_style").and_then(|v| v.as_bool());
        remove(b, "section_number");
        if !b["content"].is_array() {
            continue;
        }
        match numbered {
            Some(true) => {
                counters.truncate(depth);
                if counters.len() < depth {
                    counters.resize(depth, 1u32.into());
                } else {
                    counters[depth - 1] += 1u32
                }
                let number = counters
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(".");
                b["content"]
                    .as_array_mut()
                    .unwrap()
                    .splice(0..0, text_spans(&format!("{number} "), &[]));
            }
            Some(false) => {
                let visible = text(b);
                if let Some(number) = NUMBER.captures(&visible)
                    && let Ok(parts) = number[1]
                        .split('.')
                        .map(str::parse)
                        .collect::<std::result::Result<Vec<BigUint>, _>>()
                    && parts.len() == depth
                {
                    counters = parts
                }
            }
            None => {}
        }
    }
}
type Targets = HashMap<String, (String, Option<i64>)>;

/// 将目录叶子绑定到首个有效锚点，题注仍投影为文本。
pub(super) fn office_index_titles(pages: &mut [Vec<Value>]) {
    let mut targets = Targets::new();
    for b in pages.iter().flatten() {
        let candidates = if matches!(kind(b), "image" | "table" | "chart" | "code") {
            arr(&b["content"])
        } else {
            std::slice::from_ref(b)
        };
        for candidate in candidates {
            let anchor = candidate["anchor"]
                .as_str()
                .unwrap_or("")
                .trim_matches(is_space);
            if anchor.is_empty() {
                continue;
            }
            let k = kind(candidate);
            let level = candidate["level"].as_i64();
            let dest = match k {
                "text" => (k.to_owned(), level),
                "paragraph_title" | "doc_title" if level.is_some() => (k.to_owned(), level),
                _ if child_role(k).is_some()
                    && !text(candidate).trim_matches(is_space).is_empty() =>
                {
                    ("text".into(), None)
                }
                _ => continue,
            };
            targets.entry(anchor.into()).or_insert(dest);
        }
    }
    for b in pages.iter_mut().flatten().filter(|b| kind(b) == "index") {
        rewrite_index(b, &targets)
    }
}
/// 递归处理嵌套目录，找不到锚点时保留原文。
fn rewrite_index(b: &mut Value, targets: &Targets) {
    let Some(children) = b.get_mut("content").and_then(Value::as_array_mut) else {
        return;
    };
    for child in children {
        match kind(child) {
            "index" => rewrite_index(child, targets),
            "text" => {
                let anchor = remove(child, "anchor")
                    .and_then(|a| a.as_str().map(|s| s.trim_matches(is_space).to_owned()))
                    .unwrap_or_default();
                if let Some((target, level)) = targets.get(&anchor) {
                    child["type"] = target.as_str().into();
                    child["anchor"] = anchor.into();
                    if let Some(v) = *level {
                        child["level"] = v.into()
                    } else {
                        remove(child, "level");
                    }
                }
            }
            _ => {}
        }
    }
}
/// 每层列表使用独立序号，宿主给定的项目标签优先，并正常推进编号。
pub(super) fn office_list(b: &mut Value) {
    let ordered = remove(b, "attribute")
        .as_ref()
        .is_some_and(|v| v == "ordered");
    remove(b, "ilevel");
    let mut next = remove(b, "start")
        .and_then(|n| match n {
            Value::String(s) => s.trim().parse::<BigUint>().ok(),
            Value::Number(n) => n.as_u64().map(Into::into).or_else(|| {
                n.as_f64()
                    .filter(|v| v.trunc() >= 0.)
                    .map(|v| (v as u64).into())
            }),
            Value::Bool(x) => Some(u32::from(x).into()),
            _ => None,
        })
        .unwrap_or_else(|| 1u32.into());
    let Some(children) = b.get_mut("content").and_then(Value::as_array_mut) else {
        return;
    };
    for child in children {
        match kind(child) {
            "list" => office_list(child),
            "text" => {
                let label = remove(child, "list_label");
                let Some(spans) = child.get_mut("content").and_then(Value::as_array_mut) else {
                    continue;
                };
                let label = label
                    .as_ref()
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim_matches(is_space);
                let prefix = if !label.is_empty() {
                    format!("{label} ")
                } else if ordered {
                    format!("{next}. ")
                } else {
                    "- ".into()
                };
                if ordered {
                    next += 1u32
                }
                spans.splice(0..0, text_spans(&prefix, &[]));
            }
            _ => {}
        }
    }
}
pub(super) type ListMembers = std::collections::BTreeMap<usize, Vec<usize>>;

/// 先记录列表成员位置，不影响视觉标注对原始块序列的邻接判断。
pub(super) fn list_members(blocks: &[Value]) -> ListMembers {
    let boxes: Vec<_> = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| kind(b) == "list")
        .map(|(i, b)| (i, bbox(b)))
        .collect();
    let mut owners = ListMembers::new();
    if !boxes.is_empty() {
        for t in ["text", "ref_text"] {
            for (i, b) in blocks.iter().enumerate().filter(|(_, b)| kind(b) == t) {
                let source = bbox(b);
                if let Some(&(parent, _)) = boxes.iter().find(|(_, target)| {
                    calculate_overlap_area_in_bbox1_area_ratio(source, *target) >= 0.8
                }) {
                    owners.entry(parent).or_default().push(i);
                }
            }
        }
    }
    owners
}
/// 按原始索引移动列表成员，类型平局保留先见的普通文本，删除空列表。
pub(super) fn attach_lists(blocks: &mut [Value], mut owners: ListMembers) {
    for i in 0..blocks.len() {
        if kind(&blocks[i]) != "list" {
            continue;
        }
        let Some(positions) = owners.remove(&i) else {
            blocks[i] = Value::Null;
            continue;
        };
        let items: Vec<_> = positions.into_iter().map(|j| blocks[j].take()).collect();
        let n = items.iter().filter(|b| kind(b) == "text").count();
        blocks[i]["sub_type"] = if n >= items.len() - n {
            "text"
        } else {
            "ref_text"
        }
        .into();
        blocks[i]["content"] = Value::Array(items);
    }
}
/// 按可见字符换行位置切分目录，保留链接和样式。
pub(super) fn pdf_index(b: &mut Value) -> Result<()> {
    let Some(raw) = remove(b, "content").filter(Value::is_array) else {
        b["content"] = json!([]);
        return Ok(());
    };
    let spans = parse_inline_spans(raw)?;
    let visible = inline_text(&spans);
    let mut children = vec![];
    let mut start = 0;
    for line in visible.split('\n') {
        let end = start + line.chars().count() as isize;
        let part = slice_inline_spans(&spans, start, Some(end));
        if !part.is_empty() {
            children.push(json!({"type":"text","content":part}))
        }
        start = end + 1;
    }
    b["content"] = Value::Array(children);
    Ok(())
}
