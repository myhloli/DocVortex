//! 从独立 PDF 原件复建标记分析，按整本、切片和带原字的版面诊断三种条件检查。
#[path = "../../docvortex-pdf/examples/support/diff.rs"]
mod diff;
use docvortex_flash::tagged::*;
use docvortex_pdf::PdfDocument;
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs, path::Path};

/// 读取分组中的单个不可变快照。
fn read(base: &Path, key: &str, kind: &str) -> Value {
    let path = base.join(format!("{key}-{kind}.json.zlib"));
    serde_json::from_reader(flate2::read::ZlibDecoder::new(
        fs::File::open(path).unwrap(),
    ))
    .unwrap()
}
/// 出现差异时存储原始 Rust 输出；复测通过后清理同一项旧的差异。
fn main() {
    let keys: Vec<_> = std::env::args().skip(1).collect();
    let mut stats = BTreeMap::new();
    let (mut direct, mut isolated, mut pages, mut images) = (0, 0, 0, 0);
    let mut failures = Vec::new();
    for group in ["marked", "tagged"] {
        let base = Path::new("output/native/pdf").join(group);
        let root = base.join("rust-state");
        fs::create_dir_all(&root).unwrap();
        for (i, row) in diff::load(&base.join("index.json"))
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
        {
            let id = format!("{group}-{i}");
            if !keys.is_empty() && !keys.contains(&id) && !keys.iter().any(|s| s == group) {
                continue;
            }
            let key = row["key"].as_str().unwrap();
            let ids: Option<Vec<usize>> = serde_json::from_value(row["ids"].clone()).unwrap();
            let doc = PdfDocument::from_path(row["path"].as_str().unwrap()).unwrap();
            let mut compare = |kind: &str, want: &Value, actual: Value| {
                *stats.entry(format!("{group}-{kind}")).or_insert(0usize) += 1;
                let target = root.join(format!("{key}-{kind}.json"));
                if &actual == want {
                    if target.exists() {
                        fs::remove_file(target).unwrap()
                    }
                } else {
                    let d = diff::difference(want, &actual);
                    if failures.len() < 15 {
                        eprintln!("{id} {kind} {d}")
                    }
                    failures.push(json!([id, kind, d]));
                    fs::write(target, serde_json::to_vec(&actual).unwrap()).unwrap()
                }
            };
            let mut plan = prepare_tagged_analysis(&doc, ids.as_deref(), group == "tagged")
                .unwrap()
                .unwrap();
            compare("state", &read(&base, key, "state"), plan.state());
            let output = read(&base, key, "output");
            // 顺序修复在组装后执行。此处先检查尚未应用修复的结构，其余字段不变。
            let mut extension = output["extension"].clone();
            extension.as_object_mut().unwrap().remove("order_repairs");
            compare("extension", &extension, plan.extension());
            let fallback = if plan.needs_residual() {
                isolated += 1;
                serde_json::from_value(read(&base, key, "fallback")).unwrap()
            } else {
                direct += 1;
                vec![vec![]; ids.as_ref().map_or(doc.page_count(), Vec::len)]
            };
            let result = plan.assemble(fallback).unwrap();
            pages += result.len();
            images += result
                .iter()
                .flatten()
                .filter(|m| m.contains_key("image_base64"))
                .count();
            compare(
                "output",
                &output,
                json!({"pages":result,"diagnostics":plan.diagnostics,"extension":plan.extension()}),
            );
        }
    }
    println!("direct {direct} isolated {isolated} pages {pages} images {images}");
    println!("{stats:?} failures {}", failures.len());
    if keys.is_empty() {
        fs::write(
            "output/native/pdf/tagged/failures.json",
            serde_json::to_vec_pretty(&failures).unwrap(),
        )
        .unwrap()
    }
    assert!(!stats.is_empty() && failures.is_empty())
}
