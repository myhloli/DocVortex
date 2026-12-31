//! 仅供原测试调用 SDK，输入不包含任何期望输出。
use docvortex_pagination::*;
use docvortex_schema::{FormatException, Result};
use serde_json::{Value, json};

/// 按公开接口接收选项、保存的计划或源图，输出实际 PDF 供独立解码器读取。
fn invoke(q: &Value) -> Result<Value> {
    let op = q["op"].as_str().expect("operation");
    match op {
        "options" => {
            let options = if q["nan"] == true {
                ImagePaginationOptions {
                    dpi: f64::NAN.into(),
                    ..Default::default()
                }
            } else {
                ImagePaginationOptions::from_dict(q["options"].clone())?
            };
            options.validate()?;
            Ok(json!(options))
        }
        "plan" => {
            let plan = ImagePaginationPlan::from_dict(q["plan"].clone())?;
            let mut exported = plan.to_dict()?;
            assert_eq!(exported, q["plan"]);
            exported["cuts"][1] = json!(13);
            assert_eq!(plan.to_dict()?, q["plan"]);
            Ok(json!({"sha":plan.sha256()?,"plan":plan.to_dict()?}))
        }
        "normalize" | "replay" => {
            let bytes = hex::decode(q["source"].as_str().unwrap()).unwrap();
            let output = if op == "replay" {
                replay_image_pdf(&bytes, &ImagePaginationPlan::from_dict(q["plan"].clone())?)?
            } else {
                prepare_image_pdf(
                    &bytes,
                    Some(ImagePaginationOptions {
                        mode: PaginationMode::None,
                        encoding: Encoding::Lossless,
                        max_source_pixels: q["max"].as_u64().unwrap() as usize,
                        ..Default::default()
                    }),
                )?
            };
            Ok(json!({"plan":output.plan.to_dict()?,"pdf":hex::encode(output.pdf_bytes)}))
        }
        _ => panic!("unknown operation"),
    }
}

/// 只有业务错误可以序列化，校验器异常必须退出。
fn main() {
    let q: Value = serde_json::from_reader(std::io::stdin().lock()).unwrap();
    let response = match invoke(&q) {
        Ok(v) => json!({"out":v}),
        Err(e) => {
            json!({"error":{"kind":if e.format==Some(FormatException::ImagePaginationLimitError){"ImagePaginationLimitError"}else{"ValueError"},"message":e.message}})
        }
    };
    println!("{response}");
}
