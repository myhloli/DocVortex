//! 用同一工作簿分别重放源数据、缓存、损坏工作簿回退、独立工作表路径。
use anyhow::{Result, ensure};
use docvortex_office::charts::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
/// 读取内容寻址语料，验证输入未被覆盖。
fn load(key: &Value) -> Result<Vec<u8>> {
    let id = key.as_str().unwrap();
    let raw = fs::read(format!("output/native/inputs/{id}"))?;
    ensure!(hex::encode(Sha256::digest(&raw)) == id);
    Ok(raw)
}
/// 逐字段精确比较所有 HTML，保留错误用例以便回归。
fn main() -> Result<()> {
    let cases: Vec<Value> =
        serde_json::from_slice(&fs::read("output/native/office-charts/index.json")?)?;
    let mut errors = vec![];
    for (i, c) in cases.iter().enumerate() {
        let d = load(&c["xml"])?;
        let w = load(&c["book"])?;
        let r = json!({"label":c["label"],"xml":c["xml"],"book":c["book"],"cache":chart_html(&d,&[])?, "full":chart_html(&d,&w)?, "fallback":workbook_table(&w)?, "truncated":chart_html(&d,&w[..w.len().min(35)])?, "chart_type":chart_type(&d)});
        if *c != r {
            errors.push((i, r))
        }
    }
    fs::write(
        "output/native/office-charts/errors.json",
        serde_json::to_vec(&errors)?,
    )?;
    println!(
        "{} charts, {} renders, {} differing cases",
        cases.len(),
        cases.len() * 4,
        errors.len()
    );
    ensure!(errors.is_empty());
    Ok(())
}
