//! 由实际 PDF 预览检验图片工厂与分页入口的物理尺寸和 DPI。
#[path = "support/diff.rs"]
mod diff;
use docvortex_pdf::{PdfDocument, PdfOptions};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
/// 在内存建文档并逐页比对，验证预览长边上限与源图方向共同生效。
fn main() {
    let base = Path::new("output/native");
    let ix = diff::load(&base.join("pdf/from-image.json"));
    let (mut n, mut failed) = (0, 0);
    for (i, row) in ix.as_array().unwrap().iter().enumerate() {
        let data = fs::read(
            base.join("pagination/blobs")
                .join(row["key"].as_str().unwrap()),
        )
        .unwrap();
        let opts = PdfOptions {
            render_scale: row["scale"].as_f64().unwrap(),
            render_max_edge: row["edge"].as_u64().unwrap() as u32,
        };
        let pagination = serde_json::from_value(row["options"].clone()).unwrap();
        let doc = if opts == PdfOptions::default() {
            PdfDocument::from_image(&data, pagination)
        } else {
            PdfDocument::from_image_with_options(&data, opts, pagination)
        }
        .unwrap();
        let actual = Value::Array(
            (0..doc.page_count())
                .map(|k| {
                    let p = doc.render_page(k, None).unwrap();
                    n += 1;
                    json!([
                        doc.page_size(k).unwrap(),
                        p.scale,
                        p.image.size(),
                        hex::encode(Sha256::digest(p.image.pixels()))
                    ])
                })
                .collect(),
        );
        if actual != row["pages"] {
            failed += 1;
            eprintln!(
                "diff {i} {} {}",
                row["kind"],
                diff::difference(&row["pages"], &actual)
            )
        }
    }
    println!(
        "{} calls {n} pages {failed} failures",
        ix.as_array().unwrap().len()
    );
    assert_eq!(failed, 0)
}
