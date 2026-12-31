//! 按冻结测试提供的原始字段运行模型验证，不从原版输出构造输入。
use anyhow::{Result, ensure};
use docvortex_schema::{self as schema, ErrorKind, JsonOptions, MiddleJson, ModelJson, PageInfo};
use serde_json::{Value, json};
use std::{fs, path::Path};

/// 同时匹配省略默认值、完整和移除定位与图片字段后的协议表示。
fn views(f: impl Fn(JsonOptions<'_>) -> Value) -> Value {
    let projected = JsonOptions {
        exclude_none: true,
        exclude_block_fields: &["index", "bbox", "image_base64"],
        ..JsonOptions::FULL
    };
    json!([
        f(JsonOptions::default()),
        f(JsonOptions::FULL),
        f(projected)
    ])
}

/// 不同协议入口独立解码输入，特别保留显式页映射和整本状态。
fn evaluate(op: &str, v: Value) -> schema::Result<Value> {
    let data = match op {
        "model" => {
            let m = ModelJson::from_dict(v)?;
            return Ok(
                json!({"views":views(|o|m.to_dict(o)),"map":m.resolved_page_indices(),"full":m.is_full_document()}),
            );
        }
        "middle" => {
            let m = MiddleJson::from_dict(v)?;
            views(|o| m.to_dict(o))
        }
        "page" => {
            let page: PageInfo = serde_json::from_value(v)?;
            views(|o| page.to_dict(o))
        }
        "block" => {
            let block = schema::parse_block(v)?;
            views(|o| block.to_dict(o))
        }
        "inline_span" => {
            let span = schema::parse_inline_span(v)?;
            views(|o| span.to_dict(o))
        }
        "inline_spans" => Value::Array(
            schema::parse_inline_spans(v)?
                .iter()
                .map(|s| views(|o| s.to_dict(o)))
                .collect(),
        ),
        _ => panic!("未登记的协议类型 {op}"),
    };
    Ok(json!({"views":data}))
}

/// 宿主框架的类型校验使用相同拒绝条件。显式业务消息另行逐条对照。
fn main() -> Result<()> {
    let dir = Path::new("output/schema/observed");
    let rows: Vec<Value> = serde_json::from_slice(&fs::read(dir.join("index.json"))?)?;
    let (mut differences, mut errors, mut messages) = (Vec::new(), Vec::new(), Vec::new());
    for (i, row) in rows.iter().enumerate() {
        let op = row["op"].as_str().unwrap();
        let got = evaluate(op, row["input"].clone());
        let accepted = match &got {
            Ok(value) => ["views", "map", "full"].iter().all(|&k| value[k] == row[k]),
            Err(e) => {
                let business = if let Some(items) = row.get("validation") {
                    (items[0]["kind"] == "value_error").then(|| {
                        items[0]["msg"]
                            .as_str()
                            .unwrap()
                            .trim_start_matches("Value error, ")
                    })
                } else {
                    row["error"].as_str()
                };
                errors.push(json!({"i":i,"text":e.message,"business":business}));
                if let Some(msg) = business
                    && msg != e.message
                {
                    messages.push(i);
                }
                e.kind == ErrorKind::InvalidData
                    && e.code == "invalid_data"
                    && row.get("error").is_some()
            }
        };
        if !accepted {
            differences.push(json!({"i":i,"actual":got}));
        }
    }
    fs::write(
        dir.join("report.json"),
        serde_json::to_vec_pretty(
            &json!({"count":rows.len(),"differences":differences,"errors":errors,"messages":messages}),
        )?,
    )?;
    println!(
        "{} operations, {} rejected, {} different values, {} different messages",
        rows.len(),
        errors.len(),
        differences.len(),
        messages.len()
    );
    ensure!(!rows.is_empty() && differences.is_empty() && messages.is_empty());
    Ok(())
}
