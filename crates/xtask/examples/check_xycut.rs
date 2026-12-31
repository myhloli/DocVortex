//! 确认所有迁移共用的阅读顺序与固定基线一致。
use anyhow::{Result, ensure};
use docvortex_common::xycut::{Config, order};
use serde_json::Value;
/// 每个输入均核对完整索引排列，覆盖空框和非法坐标。
fn main() -> Result<()> {
    let rows: Vec<Value> = serde_json::from_slice(&std::fs::read("output/native/xycut.json")?)?;
    ensure!(rows.len() == 2400);
    for (i, row) in rows.iter().enumerate() {
        let boxes: Vec<_> = serde_json::from_value(row["boxes"].clone())?;
        let cfg = Config {
            beta: row["beta"].as_f64().unwrap(),
            density_threshold: row["density_threshold"].as_f64().unwrap(),
            root_median_width: row["root_median_width"].as_f64(),
            min_vertical_gap: row["min_vertical_gap"].as_f64().unwrap(),
        };
        let ids = order(&boxes, cfg);
        ensure!(
            serde_json::to_value(&ids)? == row["expected"],
            "case {i}: {ids:?} vs {}",
            row["expected"]
        );
    }
    println!("{} reading orders matched", rows.len());
    Ok(())
}
