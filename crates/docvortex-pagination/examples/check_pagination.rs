//! 使用实际公开协议验证原版每个调用。PDF 文件另行回读，不依赖对象编号。
use docvortex_pagination::*;
use docvortex_schema::{FormatException, Result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};
/// 保存可复验的文件，内容哈希仅用于寻址。
fn blob(root: &Path, data: &[u8]) -> String {
    let hash = hex::encode(Sha256::digest(data));
    let file = root.join("rust/blobs").join(&hash);
    if !file.exists() {
        fs::write(&file, data).unwrap()
    }
    hash
}
/// 导出 Python 参考程序同形的完整计划元数据。
fn output(root: &Path, data: &[u8], p: Option<&ImagePaginationPlan>) -> Value {
    json!({"pdf":blob(root,data),"sha":p.map(|p|p.sha256().unwrap()),"canonical":p.map(|p|p.to_json().unwrap()),"plan":p.map(|p|p.to_dict().unwrap()),"rects":p.map(|p|p.source_rects())})
}
/// 按参考调用的具体资源限制执行，限额逐次传入。
fn dispatch(root: &Path, data: &[u8], row: &Value) -> Result<Value> {
    let l: Limits = serde_json::from_value(row["limits"].clone()).unwrap();
    let args = &row["params"];
    let pagination = if args["pagination"].is_null() {
        None
    } else {
        Some(ImagePaginationOptions::from_dict(
            args["pagination"].clone(),
        )?)
    };
    let r = match row["op"].as_str().unwrap() {
        "prepare_single_image_pdf" => {
            let r = l.check_single(data, pagination.unwrap())?;
            let mut v = output(root, &r.pdf_bytes, r.plan.as_ref());
            v.as_object_mut().unwrap().extend(json!({"status":r.status,"source_pdf_sha256":r.source_pdf_sha256,"reason":r.reason,"source_image_sha256":r.source_image_sha256,"source_matrix":r.source_matrix,"source":r.source_image_bytes.as_deref().map(|s|blob(root,s))}).as_object().unwrap().clone());
            return Ok(v);
        }
        "read_single_image_rgb" => {
            let r = l.check_rgb(
                data,
                args["min_width"].as_u64().unwrap() as usize,
                args["max_pixels"].as_u64().unwrap() as usize,
            )?;
            return Ok(r.map_or(Value::Null,|img|json!({"mode":"RGB","rgb":hex::encode(Sha256::digest(img.pixels())),"size":img.size()})));
        }
        "prepare_image_pdf" => l.check_prepare(data, pagination)?,
        "replay_image_pdf" => {
            l.check_replay(data, &ImagePaginationPlan::from_dict(args["plan"].clone())?)?
        }
        _ => unreachable!(),
    };
    Ok(output(root, &r.pdf_bytes, Some(&r.plan)))
}
/// 对照规范 JSON、原始字段、像素哈希和错误。源 PDF 未采用时验证原封不动。
fn main() {
    let root = Path::new("output/native/pagination");
    let mut options = std::env::args().skip(1);
    let group = options.next().unwrap_or("tests".into());
    let only = options.collect::<Vec<_>>();
    let folder = root.join("rust").join(&group);
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir_all(root.join("rust/blobs")).unwrap();
    let rows: Vec<Value> =
        serde_json::from_slice(&fs::read(root.join(format!("{group}.json"))).unwrap()).unwrap();
    let mut failures = vec![];
    let mut n = 0;
    let mut plans = 0;
    let mut pages = 0;
    let mut identities = BTreeMap::new();
    let mut repeated = 0;
    for (i, row) in rows.iter().enumerate() {
        if !only.is_empty() && !only.contains(&i.to_string()) {
            continue;
        }

        let data = fs::read(root.join("blobs").join(row["input"].as_str().unwrap())).unwrap();
        let result = match dispatch(root, &data, row) {
            Ok(out) => json!({"out":out}),
            Err(e) => {
                json!({"error":{"kind":if e.format==Some(FormatException::ImagePaginationLimitError){"ImagePaginationLimitError"}else{"ValueError"},"message":e.message}})
            }
        };
        fs::write(
            folder.join(format!("{i}.json")),
            serde_json::to_vec(&result).unwrap(),
        )
        .unwrap();
        let mut actual = result["out"].clone();
        let mut expected = row["out"].clone();
        let mut same = true;
        if actual["pdf"].is_string()
            && expected["pdf"].is_string()
            && actual["status"] != "not_applicable"
        {
            if let Some(key) = actual["sha"].as_str() {
                plans += 1;
                pages += actual["rects"].as_array().unwrap().len();
                if let Some(prev) = identities.insert(key.to_owned(), actual["pdf"].clone()) {
                    repeated += 1;
                    same = prev == actual["pdf"];
                }
            }
            actual.as_object_mut().unwrap().remove("pdf");
            expected.as_object_mut().unwrap().remove("pdf");
        }
        if result["error"] != row["error"] || expected != actual || !same {
            failures.push(i);
            eprintln!(
                "DIFF {group} {i} {} {} {} {}",
                row["tests"][0], row["error"], result["error"], same
            )
        }
        n += 1;
        if group == "real" {
            eprintln!("{i}: {plans} plans {pages} pages")
        }
    }
    let report =
        json!({"calls":n,"failures":failures,"plans":plans,"pages":pages,"repeated":repeated});
    println!("{report}");
    if only.is_empty() {
        fs::write(
            root.join(format!("{group}-report.json")),
            report.to_string(),
        )
        .unwrap()
    }
    if !failures.is_empty() {
        std::process::exit(1)
    }
}
