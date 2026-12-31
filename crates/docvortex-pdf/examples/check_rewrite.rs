//! 用相同目录中的真实原件进行 PDFium 重写，再用 Rust SDK 从新缓冲重新打开选页。
use docvortex_pdf::{Bbox, PdfDocument, safe_rewrite_pdf_bytes_with_pdfium_result};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
/// 读取由独立基线进程生成的测试向量。
fn rows(name: &str) -> Vec<Value> {
    serde_json::from_slice(&fs::read(format!("output/native/pdf/{name}.json")).unwrap()).unwrap()
}
/// 同时覆盖值复制、修改累加器、顺逆序坐标和四个方向。
fn check_box(v: Value) {
    let b = Bbox::new(
        serde_json::from_value(v[0].clone()).unwrap(),
        v[2].as_bool().unwrap(),
    );
    let other: Bbox = serde_json::from_value(v[1].clone()).unwrap();
    let mut merged = b.copy();
    merged.merge_inplace(other);
    let result = json!([
        b.copy(),
        b.size(),
        b.center(),
        b.width(),
        b.height(),
        b.area(),
        b.x_start(),
        b.x_end(),
        b.y_start(),
        b.y_end(),
        b.overlap_x(other),
        b.overlap_y(other),
        b.intersection_area(other),
        b.intersection_pct(other),
        b.merge(other),
        merged,
        ([0, 90, 180, 270].map(|r| b.rotate(100., 80., r).unwrap()))
    ]);
    assert_eq!(v[3], result, "{v}");
    assert!(b.rotate(100., 80., 45).is_err());
}
/// 回读新文档及保留的物理页号，原件回退时要求连文件字节也完全一致。
fn main() {
    let boxes = rows("bbox");
    let count = boxes.len();
    for v in boxes {
        check_box(v)
    }
    let records = rows("rewrite");
    let (mut pages, mut original) = (0, 0);
    for v in &records {
        let src = v["path"]
            .as_str()
            .map_or_else(|| b"%PDF-1.7\n%%EOF".to_vec(), |s| fs::read(s).unwrap());
        assert_eq!(v["sha"], hex::encode(Sha256::digest(&src)));
        let req = &v["request"];
        let ids: Option<Vec<i64>> = serde_json::from_value(req["page_indices"].clone()).unwrap();
        let result = safe_rewrite_pdf_bytes_with_pdfium_result(
            &src,
            req["start_page_id"].as_i64().unwrap_or(0),
            req["end_page_id"].as_i64(),
            ids.as_deref(),
        )
        .unwrap();
        let evidence = if result.used_original {
            original += 1;
            assert_eq!(result.pdf_bytes, src);
            None
        } else {
            let doc = PdfDocument::open(result.pdf_bytes).unwrap();
            pages += doc.page_count();
            Some(
                (0..doc.page_count())
                    .map(|i| {
                        let p = doc.render_page(i, Some(0.5)).unwrap();
                        json!([
                            doc.page_size(i).unwrap(),
                            doc.page_rotation(i).unwrap(),
                            doc.page_char_count(i).unwrap(),
                            p.image.size(),
                            hex::encode(Sha256::digest(p.image.pixels()))
                        ])
                    })
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(
            v["result"],
            json!([
                result.retained_page_indices,
                result.broken_page_indices,
                result.used_original,
                evidence
            ]),
            "{} {req}",
            v["path"]
        );
    }
    println!(
        "{count} bbox pairs, {} rewrites, {pages} pages, {original} fallbacks",
        records.len()
    )
}
