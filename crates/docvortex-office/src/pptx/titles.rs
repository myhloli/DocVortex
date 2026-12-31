//! 单页标题提升，字号统一使用十分之一磅整数比较，避免参与持久化。
use super::*;
use std::collections::BTreeMap;
/// 在非标题且非全粗体段落中统计正文字号，平票取较小值。
fn body_size(blocks: &[Value]) -> Option<i64> {
    let mut sizes = BTreeMap::new();
    for b in blocks {
        if b["type"] == "text"
            && b["level"].is_null()
            && b["_bold"] != true
            && let Some(size) = b["_size"].as_i64()
        {
            *sizes.entry(size).or_insert(0usize) += 1;
        }
    }
    sizes.into_iter().rev().max_by_key(|v| v.1).map(|v| v.0)
}
/// 从强标题和次标题的字号间距判断层级，副标题始终退回正文。
pub(super) fn apply(blocks: &mut [Value], first: bool) {
    let body = body_size(blocks);
    let mut bold: Vec<_> = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| b["type"] == "text" && b["level"].is_null() && b["_bold"] == true)
        .filter_map(|(i, b)| Some((b["_size"].as_i64()?, i)))
        .collect();
    bold.sort_unstable_by(|a, b| b.cmp(a));
    if let Some(&(size, i)) = bold.first()
        && body.is_none_or(|v| size >= v.saturating_add(40))
        && bold.get(1).is_none_or(|v| size >= v.0.saturating_add(20))
    {
        blocks[i]["level"] = json!(2);
    }
    if let Some(body) = body
        && let Some(title) = blocks
            .iter()
            .filter(|b| b["level"] == 2)
            .filter_map(|b| b["_size"].as_i64())
            .max()
        && let Some(&(sub, _)) = bold
            .iter()
            .find(|(size, i)| *size < title && blocks[*i]["level"].is_null())
        && sub >= body.saturating_add(20)
        && title >= sub.saturating_add(20)
    {
        for (s, i) in bold {
            if s == sub && blocks[i]["level"].is_null() {
                blocks[i]["level"] = json!(3)
            }
        }
    }
    for block in blocks {
        if block["type"] != "text" {
            continue;
        }
        let obj = block.as_object_mut().unwrap();
        obj.remove("_size");
        obj.remove("_bold");
        let role = obj.remove("_role");
        if !obj.contains_key("level") {
            continue;
        }
        match role.as_ref().and_then(Value::as_str) {
            Some("subTitle") => {
                obj.remove("level");
            }
            Some("ctrTitle") if first => {
                obj.insert("type".into(), json!("doc_title"));
                obj.insert("level".into(), json!(1));
            }
            _ => {
                obj.insert("type".into(), json!("paragraph_title"));
            }
        }
    }
}
