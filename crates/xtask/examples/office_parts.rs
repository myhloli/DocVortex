//! 以独立目录留存 Office 图片、公式、图表等部件差异，保留所有请求约束。
#[path = "shared/media.rs"]
mod media;
use anyhow::{Result, ensure};
use docvortex::formats;
use docvortex_office as office;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

/// 仅归一化原版的资源异常名，核验全部原始文字和参数。
fn exception(e: docvortex::DocumentError) -> Value {
    json!({"error":{"kind":format!("{:?}",e.format.unwrap()),"code":e.code,"message":e.message,"param":e.param}})
}
/// 按真实输入重新执行，不从参照结果中获得任何参数。
fn run(data: &[u8], r: &Value) -> docvortex::Result<Value> {
    let op = r["op"].as_str().unwrap();
    let part = r["part"].as_str().unwrap_or_default();
    let mime = r["mime"].as_str().unwrap_or_default();
    let result = match op {
        "omml" => {
            let doc = office::opc::parse(std::str::from_utf8(data).unwrap())?;
            match office::equation::omml_latex(doc.root_element()) {
                Ok(s) => Some(s),
                Err(key) => {
                    return Ok(
                        json!({"error":{"kind":"KeyError","message":format!("\x27{key}\x27"),"code":null,"param":null}}),
                    );
                }
            }
        }
        "embedded" => {
            let mut decoder = office::equation::ImageDecoder::default();
            decoder.total_bytes = r["total"].as_u64().unwrap() as usize;
            let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                decoder.decode(data, part, mime)
            }));
            let value = match decoded {
                Ok(v) => v?,
                Err(e) if e.is::<std::collections::TryReserveError>() => {
                    return Ok(
                        json!({"error":{"kind":"MemoryError","message":"oom","param":null,"code":null}}),
                    );
                }
                Err(e) => std::panic::resume_unwind(e),
            };
            return Ok(json!({"result":value,"total":decoder.total_bytes}));
        }
        "mtef" => office::equation::decode_mtef(data)?,
        "mtef_v3" => office::equation::decode_mtef_v3(data)?,
        "mtef_v5" | "mtef5" => office::equation::decode_mtef_v5(data)?,
        "equation_native" => office::equation::decode_equation_native(data)?,
        "equation_object" => office::equation::decode_equation_object(data)?,
        "image" => office::images::serialize_office_image(
            data,
            part,
            mime,
            serde_json::from_value(r["size"].clone()).unwrap(),
            r["limited"] == true,
        ),
        _ => panic!("unknown {op}"),
    };
    Ok(json!({"result":result}))
}
/// 摘要复核与定点重放，记录每一处不一致的真实值。
fn main() -> Result<()> {
    let base = Path::new("output/native/office-parts");
    let output = base.join("rust");
    fs::create_dir_all(&output)?;
    let filters = std::env::args().skip(1).collect::<Vec<_>>();
    let images = if filters.is_empty() {
        media::Media::load("output/native/office-parts/media-equivalents.json")?
    } else {
        Default::default()
    };
    let mut media_fields = 0;
    let mut counts = BTreeMap::new();
    let mut differs = vec![];
    let cases: Vec<Value> = serde_json::from_slice(&fs::read(base.join("parts.json"))?)?;
    for (i, mut row) in cases.into_iter().enumerate() {
        let map = row.as_object_mut().unwrap();
        let req = map.remove("request").unwrap();
        let op = req["op"].as_str().unwrap();
        if !filters.is_empty() && !filters.iter().any(|s| s == op || s == &i.to_string()) {
            continue;
        }
        *counts.entry(op.to_string()).or_insert(0usize) += 1;
        map.remove("tests");
        let sha = req["input"].as_str().unwrap();
        let data = fs::read(base.join("../inputs").join(sha))?;
        ensure!(hex::encode(Sha256::digest(&data)) == sha);
        let raw = formats::validation::with_limits(
            serde_json::from_value(req["limits"].clone())?,
            || run(&data, &req),
        )
        .unwrap_or_else(exception);
        let path = output.join(format!("{i}.json"));
        media_fields += images.align(&mut row, &raw, false);
        if row != raw {
            differs.push(i);
            fs::write(path, serde_json::to_vec(&raw)?)?
        } else if !filters.is_empty() && path.exists() {
            fs::remove_file(path)?
        }
    }
    println!("{media_fields} media fields validated separately");
    let report = json!({"counts":counts,"different":differs,"media_fields":media_fields});
    fs::write(
        base.join(format!("report-{}.json", filters.join("-"))),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!("Office parts {counts:?}, {} different", differs.len());
    ensure!(
        differs.is_empty(),
        "first differences {:?}",
        &differs[..differs.len().min(25)]
    );
    Ok(())
}
