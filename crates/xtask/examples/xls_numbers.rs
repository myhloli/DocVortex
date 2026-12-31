//! 原生实现与 BIFF 数值显示样本逐项比较，保留所有失败位置。
use anyhow::{Result, ensure};
use docvortex::office::xls::number;
use serde_json::{Value, json};
use std::fs;
/// 按原始双精度浮点位模式还原输入，避免 JSON 小数引入额外误差。
fn main() -> Result<()> {
    let sample: Value = serde_json::from_slice(&fs::read("output/native/xls-numbers.json")?)?;
    let codes = sample["codes"].as_array().unwrap();
    let rows = sample["values"].as_array().unwrap();
    let mut errors = vec![];
    for (i, r) in rows.iter().enumerate() {
        let code = codes[r[0].as_u64().unwrap() as usize].as_str();
        let n = f64::from_bits(u64::from_str_radix(r[1].as_str().unwrap(), 16)?);
        let found = number::number(n, code, r[2].as_bool().unwrap());
        if r[3] != found {
            errors.push(json!([i, n, code, r[3], found]))
        }
    }
    for (i, c) in codes.iter().enumerate() {
        let found = number::text("hi", c.as_str());
        if found != sample["text"][i] {
            errors.push(json!([i, "hi", c, sample["text"][i], found]))
        }
    }
    fs::write(
        "output/native/xls-numbers-differences.json",
        serde_json::to_vec(&errors)?,
    )?;
    println!(
        "{} numbers, {} text, {} differences",
        rows.len(),
        codes.len(),
        errors.len()
    );
    ensure!(errors.is_empty());
    Ok(())
}
