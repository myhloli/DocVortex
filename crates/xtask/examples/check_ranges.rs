//! 对比新旧页码请求和历史结果，异常严格比较三个字段。
use docvortex_common::page_range::*;
use docvortex_schema::Result;
use serde_json::{Value, json};
use std::fs;

/// 成功值转 JSON，失败值保留原始错误协议。
fn checked<T: serde::Serialize>(result: Result<T>) -> Value {
    match result {
        Ok(v) => json!(v),
        Err(e) => json!(e),
    }
}
/// 每个输入执行八种操作，包含零页和已求值范围。
fn main() -> anyhow::Result<()> {
    type Record = (String, usize, Vec<usize>, Option<i64>, Value);
    let records: Vec<Record> = serde_json::from_slice(&fs::read("output/page-ranges.json")?)?;
    let total = records.len() * 8;
    for (text, n, numbers, end, expected) in records {
        let raw = text.as_str();
        let set = parse_page_range_set(raw).map(|pages| {
            let mut values = pages.into_iter().collect::<Vec<_>>();
            values.sort_unstable();
            values
        });
        let actual = json!([
            checked(normalize_page_range_input(raw)),
            checked(normalize_result_page_range(raw)),
            checked(set),
            checked(count_pages_in_range(raw)),
            checked(parse_page_range(raw, n)),
            checked(expand_page_range(raw, n)),
            format_page_range(numbers),
            get_end_page_id(end, n)
        ]);
        anyhow::ensure!(actual == expected, "{raw:?} {n}: {actual} / {expected}");
    }
    println!("{total} operations matched");
    Ok(())
}
