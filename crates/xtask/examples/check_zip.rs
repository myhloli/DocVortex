//! 重放原版 OOXML 目录预检、归档预算、判型、分析和嵌入工作簿的真实调用。
use anyhow::{Result, ensure};
use docvortex::{ErrorKind, ParseOptions, extract_metadata, office, parse};
use docvortex_formats::{detection, package, validation::with_limits};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

/// 对照原调用的内存与路径形态，不在调用前向业务函数提供任何期望结果。
fn invoke(data: &[u8], file: &Path, item: &Value) -> docvortex_schema::Result<Value> {
    let opts = ParseOptions {
        file_suffix: item["suffix"].as_str().map(str::to_owned),
        ..Default::default()
    };
    Ok(match item["op"].as_str().unwrap() {
        "package" => {
            let archive = if item["path"] == true {
                package::inspected_file(fs::File::open(file)?)?
            } else {
                package::Package::open(data)?
            };
            if !archive.is_ooxml && item["probe"] == false {
                archive.validate_ooxml()?;
            }
            json!([archive.is_ooxml, archive.count])
        }
        "directory" => json!(package::checked_member_count(data)?),
        "guess_suffix_by_path" => json!(detection::guess_suffix_by_path(file)?),
        "guess_suffix_by_bytes" => json!(detection::guess_suffix_by_bytes(data, None)?),
        "extract_metadata" => {
            extract_metadata(data, opts.metadata_options())?;
            Value::Null
        }
        "parse" => {
            parse(data, opts)?;
            Value::Null
        }
        "xlsx" => json!(office::XlsxModel.predict(data)?),
        "docx" => json!(office::DocxModel.predict(data)?),
        "pptx" => json!(office::PptxModel.predict(data)?),
        "workbook" => json!(office::charts::workbook_table(data)?),
        other => panic!("未登记的操作 {other}"),
    })
}

/// 对所有拒绝核对资源错误的类型和三项协议字段，同时要求成功输入的成员总数一致。
fn main() -> Result<()> {
    let root = Path::new("output/zip-cases");
    let inputs: Vec<Value> = serde_json::from_slice(&fs::read(root.join("index.json"))?)?;
    let mut differences = vec![];
    let mut counts = BTreeMap::new();
    for (i, item) in inputs.iter().enumerate() {
        let key = item["key"].as_str().unwrap();
        let file = root.join(key);
        let data = fs::read(&file)?;
        ensure!(hex::encode(Sha256::digest(&data)) == key);
        let limits = serde_json::from_value(item["limits"].clone())?;
        let value = with_limits(limits, || invoke(&data, &file, item));
        let actual = match value {
            Ok(expected) => json!({"expected":expected}),
            Err(e) => json!({"error":e,"limit":e.kind==ErrorKind::ResourceLimit}),
        };
        *counts.entry(item["op"].as_str().unwrap()).or_insert(0usize) += 1;
        if actual.get("error") != item.get("error")
            || actual.get("expected") != item.get("expected")
            || actual.get("limit") != item.get("limit")
        {
            differences.push(json!([i, item, actual]));
        }
    }
    fs::write(
        root.join("report.json"),
        serde_json::to_vec_pretty(&json!({"counts":counts,"differences":differences}))?,
    )?;
    println!(
        "{} calls, {} differences, {counts:?}",
        inputs.len(),
        differences.len()
    );
    ensure!(inputs.len() >= 82 && differences.is_empty());
    Ok(())
}
