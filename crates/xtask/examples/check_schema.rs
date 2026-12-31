//! 重放固定版本生成的三种协议视图，定位字节和字段两种差异。
use anyhow::{Context, Result, ensure};
use docvortex_schema::{JsonOptions, MiddleJson, ModelJson, parse_block};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

/// 打印首个不同字节附近的片段，对中文使用容错展示。
fn excerpt(a: &[u8], i: usize) -> String {
    String::from_utf8_lossy(&a[i.saturating_sub(30)..a.len().min(i + 56)]).into_owned()
}

/// 比较严格语义、字段顺序、缩进及浮点表示。
fn main() -> Result<()> {
    let root = Path::new("output/schema");
    let blocks: Vec<Value> = serde_json::from_slice(&fs::read(root.join("blocks.json"))?)?;
    ensure!(blocks.len() == 29);
    for item in &blocks {
        let node = parse_block(item["input"].clone())?;
        ensure!(
            serde_json::to_value(&node)? == item["expected"],
            "block {}",
            node.kind
        );
    }
    let entries: Vec<Value> = serde_json::from_slice(&fs::read(root.join("schema.json"))?)?;
    let mut differences = vec![];
    let mut count = 0;
    for row in &entries {
        let source = row["source"].as_str().context("source")?;
        let raw = fs::read(source)?;
        let options = [
            JsonOptions::default(),
            JsonOptions::FULL,
            JsonOptions {
                exclude_none: true,
                exclude_block_fields: &["index", "bbox"],
                indent: Some(2),
                ..JsonOptions::FULL
            },
        ];
        let texts = if source.ends_with("/middle.json") {
            let doc = MiddleJson::from_json(raw).with_context(|| source.to_string())?;
            options.map(|o| doc.to_json(o))
        } else {
            let doc = ModelJson::from_json(raw).with_context(|| source.to_string())?;
            options.map(|o| doc.to_json(o))
        };
        for (view, text) in row["views"].as_array().unwrap().iter().zip(texts) {
            count += 1;
            let text = text?;
            if hex::encode(Sha256::digest(text.as_bytes())) == view[1] {
                continue;
            }
            let old = fs::read(root.join(view[0].as_str().unwrap()))?;
            let i = old
                .iter()
                .zip(text.as_bytes())
                .position(|(a, b)| a != b)
                .unwrap_or(old.len().min(text.len()));
            let semantic =
                serde_json::from_slice::<Value>(&old)? == serde_json::from_str::<Value>(&text)?;
            differences.push(json!({"view":view[0],"semantic_equal":semantic,"offset":i,
                "old":excerpt(&old,i),"new":excerpt(text.as_bytes(),i)}));
        }
    }
    let report = json!({"documents":entries.len(),"views":count,"block_variants":blocks.len(),"differences":differences});
    fs::write(
        root.join("report.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!(
        "{} documents, {count} views, {} block variants, {} differences",
        entries.len(),
        blocks.len(),
        differences.len()
    );
    ensure!(
        count == entries.len() * 3 && !entries.is_empty() && differences.is_empty(),
        "see output/schema/report.json"
    );
    Ok(())
}
