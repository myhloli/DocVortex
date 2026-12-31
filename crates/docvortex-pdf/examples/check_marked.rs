//! 以原始图形成员和同一 PDFium 页重放隔离绘制，验证回贴内容、组件标记和删除顺序。
#[path = "support/diff.rs"]
mod diff;
use diff::{difference, load};
use docvortex_pdf::{PdfDocument, marked_content::*};
use serde_json::{Value, json};
use std::{fs, path::Path};
/// 一次载入一份文档的渲染记录，几何与绘制结果保持原精度。
fn main() {
    let base = Path::new("output/native/pdf/marked");
    let keys: Vec<_> = std::env::args().skip(1).collect();
    fs::create_dir_all(base.join("rust")).unwrap();
    let (mut pages, mut images, mut removed, mut calls, mut accepted) = (0, 0, 0, 0, 0);
    let mut failures = vec![];
    let mut compare = |key: String, want: &Value, result: Value| {
        if &result != want {
            let d = difference(want, &result);
            if failures.len() < 14 {
                eprintln!("diff {key} {d}")
            }
            failures.push(json!([key, d]));
            fs::write(
                base.join("rust").join(format!("{key}.json")),
                serde_json::to_vec(&result).unwrap(),
            )
            .unwrap();
        }
    };
    for row in load(&base.join("index.json")).as_array().unwrap() {
        if row.get("renders").is_none()
            || (!keys.is_empty() && !keys.contains(&row["i"].to_string()))
        {
            continue;
        }
        let doc = PdfDocument::from_path(row["path"].as_str().unwrap()).unwrap();
        let name = format!("{}-renders.json.zlib", row["key"].as_str().unwrap());
        let records: Vec<Value> = serde_json::from_reader(flate2::read::ZlibDecoder::new(
            fs::File::open(base.join(name)).unwrap(),
        ))
        .unwrap();
        for v in records {
            let k = v["index"].as_u64().unwrap() as usize;
            let mut blocks: Vec<_> = serde_json::from_value(v["before"].clone()).unwrap();
            let n = blocks.len();
            let marked = v["marked"]
                .as_bool()
                .unwrap()
                .then(|| read_marked_page(&doc, k).unwrap());
            let opts = MarkedVisualOptions {
                marked_page: marked.as_ref(),
                background_members: serde_json::from_value(v["background"].clone()).unwrap(),
                frame_parents: serde_json::from_value(v["frame"].clone()).unwrap_or_default(),
                raster_sibling_parents: serde_json::from_value(v["parents"].clone())
                    .unwrap_or_default(),
            };
            let outcome = render_marked_visuals(&doc, k, &mut blocks, opts);
            pages += 1;
            images += blocks
                .iter()
                .filter(|b| b.contains_key("image_base64"))
                .count();
            removed += n - blocks.len();
            let result = match outcome {
                Ok(()) => json!(blocks),
                Err(e) => json!({"error":e.to_string()}),
            };
            compare(format!("{}-{k}", row["i"]), &v["after"], result);
        }
    }
    for (i, case) in load(&base.join("callouts.json"))
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let doc = PdfDocument::from_path(case[0].as_str().unwrap()).unwrap();
        let rect = |n: usize| serde_json::from_value(case[n].clone()).unwrap();
        let result = doc
            .visible_callout_underlay(
                case[1].as_u64().unwrap() as usize,
                rect(2),
                rect(3),
                rect(4),
            )
            .unwrap();
        calls += 1;
        accepted += usize::from(result.is_some());
        compare(format!("callout-{i}"), &case[5], json!(result));
    }
    let report = json!({"pages":pages,"images":images,"removed":removed,"calls":calls,"accepted":accepted,"failures":failures.len()});
    println!("{report}");
    if keys.is_empty() {
        fs::write(
            base.join("report.json"),
            serde_json::to_vec(&json!({"counts":report,"failed":failures})).unwrap(),
        )
        .unwrap()
    }
    if !failures.is_empty() {
        std::process::exit(1)
    }
}
