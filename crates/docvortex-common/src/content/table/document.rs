//! 利用相邻页首尾表格设定续表标记，保留原始 HTML 供阅读视图再合并。
use super::{rules::*, *};
use crate::postprocess::{raw::*, seal_overlaps_table};
use serde_json::Value;

/// 获取指定类型的第一个直接子块。
pub(super) fn body(b: &Value) -> Option<&Value> {
    arr(&b["content"]).iter().find(|v| kind(v) == "table_body")
}
/// 恢复表格子树中的全部可见文字。
fn block_text(b: &Value) -> String {
    if let Some(s) = b["content"].as_str() {
        return s.into();
    }
    arr(&b["content"]).iter().map(block_text).collect()
}
/// 已归属表格的标题允许从前缀判断延续，表下非延续标题不作新表证据。
fn caption_flags(current: &Value, box_current: BBox) -> (bool, bool) {
    let mut new_caption = false;
    for caption in arr(&current["content"])
        .iter()
        .filter(|v| kind(v) == "table_caption")
    {
        let s = block_text(caption);
        if is_table_continuation_text(&s) || matches_continuation_caption_prefix(&s) {
            return (true, true);
        }
        if let (Some(a), Some(b)) = (
            normalized(box_current),
            raw_bbox(&caption["bbox"]).and_then(normalized),
        ) && b[1] >= a[3]
        {
            continue;
        }
        new_caption = true;
    }
    (new_caption, false)
}
/// 续表关系只依赖原始主体的坐标和题注，避免整组范围误导表宽。
pub(super) fn related(current: &Value, previous: &Value) -> bool {
    let Some(cur) = body(current).and_then(|b| raw_bbox(&b["bbox"])) else {
        return false;
    };
    let Some(prev) = body(previous).and_then(|b| raw_bbox(&b["bbox"])) else {
        return false;
    };
    let footnotes = arr(&previous["content"])
        .iter()
        .filter(|b| kind(b) == "table_footnote")
        .count();
    let (has_caption, continuation) = caption_flags(current, cur);
    if has_caption && (!continuation || footnotes > 1) || !has_caption && footnotes > 0 {
        return false;
    }
    widths(cur, prev)
}
/// 提取表体，损坏的表格保留原样。
pub(super) fn state(table: &Value) -> Option<TableMergeState> {
    build_table_state_from_html(body(table)?["content"].as_str()?, MAX_HEADER_ROWS)
}
/// 从页边界查找表格，仅跳过装饰和与目标表体相交的印章。
fn boundary(blocks: &[Value], reverse: bool) -> Option<usize> {
    let mut seals = vec![];
    for n in 0..blocks.len() {
        let i = if reverse { blocks.len() - n - 1 } else { n };
        let b = &blocks[i];
        if ignored(b) {
            continue;
        }
        if kind(b) == "image" && b["sub_type"] == "seal" {
            seals.push(b);
            continue;
        }
        return (kind(b) == "table"
            && b.get("_pdf_structure").is_none()
            && seals.iter().all(|s| seal_overlaps_table(s, b)))
        .then_some(i);
    }
    None
}
/// 先清除过期标记，再逆序扫描连续页面。邻页首尾同表时复用其解析结果。
pub fn merge_table(pages: &mut [Value]) {
    for page in &mut *pages {
        if let Some(blocks) = page.get_mut("blocks").and_then(Value::as_array_mut) {
            for b in blocks.iter_mut().filter(|b| kind(b) == "table") {
                visit(b, |v| {
                    remove(v, "continues_prev");
                })
            }
        }
    }
    let mut cached = None;
    for p in (1..pages.len()).rev() {
        let (left, right) = pages.split_at_mut(p);
        let (prev, cur) = (&left[p - 1], &mut right[0]);
        let Some(number) = prev["page_idx"].as_i64().and_then(|v| v.checked_add(1)) else {
            continue;
        };
        if cur["page_idx"].as_i64() != Some(number) {
            continue;
        }
        let (Some(i), Some(j)) = (
            boundary(arr(&prev["blocks"]), true),
            boundary(arr(&cur["blocks"]), false),
        ) else {
            continue;
        };
        let (a, b) = (&prev["blocks"][i], &mut cur["blocks"][j]);
        if !related(b, a) {
            continue;
        }
        let Some(current) = cached
            .take()
            .and_then(|(key, value)| (key == (p, j)).then_some(value))
            .or_else(|| state(b))
        else {
            continue;
        };
        let Some(previous) = state(a) else { continue };
        if can_merge_by_structure(&current, &previous, None, None) {
            b["continues_prev"] = true.into()
        }
        cached = Some(((p - 1, i), previous))
    }
}
