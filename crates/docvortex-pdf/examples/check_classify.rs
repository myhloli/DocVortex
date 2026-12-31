//! 对照抽样、分类信号和最终类别，保留字段级差异证据。
use docvortex_pdf::{PdfDocument, classification::*};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
#[path = "support/diff.rs"]
mod diff;
use diff::{difference, load};
/// 按字段记录差异，对失败输入额外保存 Rust 输出以便定位。
fn main() {
    let base = Path::new("output/native/pdf/classification");
    let mut args = std::env::args().skip(1);
    let checks = args.next().unwrap_or_else(|| "samples".into());
    let keys = args
        .map(|v| v.parse::<usize>().unwrap())
        .collect::<Vec<_>>();
    let sampling = load(&base.join("sampling.json"));
    for row in sampling.as_array().unwrap() {
        assert_eq!(
            json!(get_sample_page_indices(
                row[0].as_u64().unwrap() as usize,
                row[1].as_u64().unwrap() as usize
            )),
            row[2]
        );
    }
    fs::create_dir_all(base.join("rust")).unwrap();
    let mut failed = Vec::new();
    let (mut files, mut pages) = (0, 0);
    for (i, row) in load(&base.join("index.json"))
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        if !keys.is_empty() && !keys.contains(&i) {
            continue;
        }
        let data = fs::read(row["path"].as_str().unwrap()).unwrap();
        let key = row["key"].as_str().unwrap();
        assert_eq!(key, hex::encode(Sha256::digest(&data)));
        let doc = PdfDocument::open(data).unwrap();
        let ids = get_sample_page_indices(doc.page_count(), MAX_SAMPLE_PAGES);
        files += 1;
        assert_eq!(row["indices"], json!(ids));
        let ext = doc.extreme_page(&ids).unwrap();
        let val = ext.map_or_else(|| json!([null, null]), |pair| json!(pair));
        let mut compare = |field: &str, want: &Value, got: Value| {
            if *want != got {
                let d = difference(want, &got);
                if failed.len() < 10 {
                    eprintln!("diff {i} {field} {d}")
                }
                failed.push(json!([i, field, d]));
                fs::write(
                    base.join("rust").join(format!("{i}-{field}.json")),
                    serde_json::to_vec(&got).unwrap(),
                )
                .unwrap()
            }
        };
        compare("extreme", &row["extreme"], val);
        if checks == "all" {
            let kind = doc.classify().unwrap();
            compare("classification", &row["classification"], json!(kind));
            assert_eq!(doc.classify().unwrap(), kind);
        }
        if row.get("samples").is_some() {
            let samples = doc.classification_samples(&ids).unwrap();
            pages += samples.len();
            let compressed = fs::read(base.join(format!("{key}.json.zlib"))).unwrap();
            let source: Value =
                serde_json::from_reader(flate2::read::ZlibDecoder::new(compressed.as_slice()))
                    .unwrap();
            compare("samples", &source, json!(samples));
            if checks != "samples" {
                let fonts = doc.font_signals(&ids);
                compare("fonts", &row["fonts"], json!(fonts));
                if checks == "all"
                    && let Some(f) = &fonts
                {
                    compare(
                        "signals",
                        &row["signals"],
                        json!(ClassificationSignals::from_samples(&samples, f)),
                    );
                }
            }
        }
    }
    let report = json!({"documents":files,"pages":pages,"sampling":sampling.as_array().unwrap().len(),"failed":failed});
    if keys.is_empty() {
        fs::write(
            base.join(format!("report-{checks}.json")),
            serde_json::to_vec(&report).unwrap(),
        )
        .unwrap()
    }
    println!(
        "{checks} {files} documents {pages} pages {} failures",
        failed.len()
    );
    if !failed.is_empty() {
        std::process::exit(1)
    }
}
