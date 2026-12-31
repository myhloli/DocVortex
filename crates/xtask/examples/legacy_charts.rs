//! 比较旧版图表源数据、HTML、缺失和错误的不同路径。
use anyhow::{Result, ensure};
use docvortex_office::xls::embedded_chart;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
/// 真实 BIFF 流和截断样本分别通过产品入口解析。
fn main() -> Result<()> {
    let cases: Value = serde_json::from_slice(&fs::read("output/native/legacy-charts.json")?)?;
    let mut failures = vec![];
    for (key, expected) in cases.as_object().unwrap() {
        let bytes = fs::read(format!("output/native/inputs/{key}"))?;
        ensure!(hex::encode(Sha256::digest(&bytes)) == *key);
        let found = match embedded_chart(&bytes) {
            Ok(h) => json!({"html":h}),
            Err(e) => json!({"error":e.format.map(|f|format!("{f:?}")),"message":e.message}),
        };
        if found != *expected {
            failures.push((key, found))
        }
    }
    fs::write(
        "output/native/legacy-charts-diff.json",
        serde_json::to_vec(&failures)?,
    )?;
    println!(
        "{} inputs, {} differences",
        cases.as_object().unwrap().len(),
        failures.len()
    );
    ensure!(failures.is_empty());
    Ok(())
}
