//! 逐一对比分隔文本的完整原始页和异常消息。
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use docvortex_formats::csv::convert_csv;
use serde_json::{Value, json};
use std::fs;

/// 按同一输入两种偏好检查，不对 HTML 或异常行号做归一化。
fn main() -> Result<()> {
    observed()?;
    let source: Vec<[Value; 3]> = serde_json::from_slice(&fs::read("output/csv-check.json")?)?;
    let mut issues = vec![];
    let mut invalid = 0;
    for (i, row) in source.iter().enumerate() {
        let bytes = STANDARD.decode(row[0].as_str().unwrap())?;
        for tab in [false, true] {
            let actual = match convert_csv(&bytes, tab) {
                Ok(pages) => json!({"pages":pages}),
                Err(e) => {
                    invalid += 1;
                    json!({"error":e.message})
                }
            };
            let expected = &row[1 + usize::from(tab)];
            if actual != *expected {
                issues.push(
                    json!({"case":i,"tab":tab,"expected":expected,"actual":actual,"source":row[0]}),
                );
            }
        }
    }
    println!(
        "{} checks, {invalid} errors, {} differences",
        source.len() * 2,
        issues.len()
    );
    fs::write(
        "output/csv-diff.json",
        serde_json::to_vec_pretty(
            &json!({"cases":source.len()*2,"errors":invalid,"differences":issues}),
        )?,
    )?;
    ensure!(issues.is_empty());
    Ok(())
}

/// 额外重放上游直接模型调用，使用捕获到的资源界限、分隔符偏好和异常文本。
fn observed() -> Result<()> {
    use docvortex_formats::csv::{CsvLimits, CsvModel};
    let folder = std::path::Path::new("output/input-cases");
    let rows: Vec<Value> = serde_json::from_slice(&fs::read(folder.join("csv.json"))?)?;
    let mut differences = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let input = &row["input"];
        let bytes = STANDARD.decode(input["bytes"].as_str().unwrap())?;
        let [
            max_bytes,
            max_rows,
            max_columns,
            max_grid_slots,
            max_rendered_bytes,
        ] = serde_json::from_value::<[usize; 5]>(input["limits"].clone())?;
        let model = CsvModel {
            limits: CsvLimits {
                max_bytes,
                max_rows,
                max_columns,
                max_grid_slots,
                max_rendered_bytes,
            },
        };
        let value = match model.predict(&bytes, input["prefer_tab"].as_bool().unwrap()) {
            Ok(data) => json!({"result":data}),
            Err(e) => json!({"error":e.message}),
        };
        if value["result"] != row["result"] || value["error"] != row["error"] {
            differences.push(json!({"i":i,"actual":value}));
        }
    }
    fs::write(
        folder.join("csv-report.json"),
        serde_json::to_vec_pretty(&json!({"count":rows.len(),"differences":differences}))?,
    )?;
    println!("{} observed, {} differences", rows.len(), differences.len());
    ensure!(rows.len() == 33 && differences.is_empty());
    Ok(())
}
