//! 原生长页 API、预算和各阶段中间产物逐次差分，成功输出再做独立 PDFium 回读。
#[path = "support/diff.rs"]
mod diff;
use docvortex_pdf::pagination::*;
use docvortex_schema::FormatException;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
/// 以 SHA-256 独立保存派生 PDF 和可重放图像。
fn blob(p: &Path, data: &[u8]) -> String {
    let key = hex::encode(Sha256::digest(data));
    let path = p.join("rust/blobs").join(&key);
    if !path.exists() {
        fs::write(path, data).unwrap()
    }
    key
}
/// 以完整冻结协议记录结果，包含原图身份和排序后的规范 JSON。
fn evaluate(p: &Path, raw: &[u8], v: &Value, l: Limits) -> Value {
    let o: LongPageOptions = serde_json::from_value(v["params"].clone()).unwrap();
    let probe = v["op"] == "preflight_long_page_pdf";
    let res = validation::run(raw, o, l, probe);
    match res {
        Ok(None) => Value::Null,
        Ok(Some(x)) => {
            let mut item = json!(&x);
            item["pdf"] = json!(blob(p, &x.pdf_bytes));
            item["source"] = json!(x.source_image_bytes.as_deref().map(|bytes| blob(p, bytes)));
            if let Some(q) = x.plan {
                item["plan"] = q.to_dict().unwrap();
                item["canonical"] = json!(q.to_json().unwrap());
                item["sha"] = json!(q.sha256().unwrap());
                item["rects"] = json!(q.source_rects())
            }
            item
        }
        Err(e) => {
            json!({"kind":if e.format==Some(FormatException::ImagePaginationLimitError){"ImagePaginationLimitError"}else if v["limits"]["broken"]==true{"KeyError"}else{"ValueError"},"message":e.message})
        }
    }
}
/// 可限定编号重跑，只有全量运行覆盖总报告。
fn main() {
    let keys = std::env::args().skip(1).collect::<Vec<_>>();
    let p = Path::new("output/native/pagination");
    let dir = p.join("rust/long");
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(p.join("rust/blobs")).unwrap();
    let ix = diff::load(&p.join("long.json"));
    let mut failed = vec![];
    let mut traces = 0;
    let mut count = 0;
    let mut outputs = 0;
    for (i, v) in ix.as_array().unwrap().iter().enumerate() {
        if !keys.is_empty() && !keys.contains(&i.to_string()) {
            continue;
        }
        count += 1;
        let data = fs::read(p.join("blobs").join(v["input"].as_str().unwrap())).unwrap();
        let l: Limits = serde_json::from_value(v["limits"].clone()).unwrap();
        let mut errors = Vec::new();
        let trace = v["trace"].as_array().unwrap();
        match validation::traces(&data, l, trace) {
            Ok(observed) => {
                for (j, t) in trace.iter().enumerate() {
                    traces += 1;
                    let target = t.get("value").unwrap_or(&t["rgb"]);
                    if *target != observed[j] {
                        errors.push(format!(
                            "trace {j} {} {}",
                            t["op"],
                            diff::difference(target, &observed[j])
                        ))
                    }
                }
            }
            Err(e) => errors.push(format!("trace {e}")),
        }
        let result = evaluate(p, &data, v, l);
        fs::write(
            dir.join(format!("{i}.json")),
            serde_json::to_vec(&result).unwrap(),
        )
        .unwrap();
        let expected = v.get("error").unwrap_or(&v["out"]);
        let mut compare = result.clone();
        if result["status"] == "prepared" {
            outputs += 1;
            compare["pdf"] = expected["pdf"].clone()
        }
        if compare != *expected {
            errors.push(diff::difference(expected, &compare))
        }
        if !errors.is_empty() {
            println!(
                "{i} {} {:?} {:?} {} {}",
                v["tests"][0].as_str().unwrap().split("::").last().unwrap(),
                result["reason"].as_str(),
                result["vector_fallback_reason"].as_str(),
                result["strategy"],
                errors.join(" | ")
            );
            failed.push(i)
        } else if i % 25 == 0 {
            println!("verified through {i}")
        }
    }
    let report = json!({"count":count,"failures":failed,"outputs":outputs,"traces":traces});
    if keys.is_empty() {
        fs::write(
            p.join("long-report.json"),
            serde_json::to_vec(&report).unwrap(),
        )
        .unwrap()
    }
    println!("{report}");
    if !failed.is_empty() {
        std::process::exit(1)
    }
}
