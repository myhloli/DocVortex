//! 回放 v0.11.5 的跨页表格发布门。使用同一份真值比较单元格，不从最终 HTML 逆推拓扑。
use super::{Region, engine, prepare_table_page};
use docvortex_pdf::PdfDocument;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path, time::Instant};

#[derive(Deserialize)]
struct Manifest {
    entries: Vec<Entry>,
    flash_targets: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    file: String,
    page_index: usize,
    table_index: usize,
    bbox: Option<[f64; 4]>,
    bbox_points: Option<[f64; 4]>,
    expected_output: String,
    review_status: String,
    rows: usize,
    cols: usize,
    span_signature: Vec<[usize; 4]>,
    text_sha256: String,
}

/// 仓库语料独立执行，离线 SDK 没有附带原始 PDF。
#[test]
#[ignore = "需要仓库内的 12 份测试 PDF，Ubuntu CI 单独执行"]
fn frozen_table_manifest() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests");
    let manifest: Manifest = serde_json::from_slice(
        &fs::read(tests.join("fixtures/native_pdf_table_cross_page_manifest.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(manifest.entries.len(), 133);
    assert_eq!(
        manifest
            .entries
            .iter()
            .filter(|e| e.review_status == "target_verified")
            .count(),
        42
    );
    assert_eq!(manifest.flash_targets.len(), 6);
    let mut files = BTreeMap::new();
    for entry in manifest.entries.iter().chain(&manifest.flash_targets) {
        assert_eq!(entry.expected_output, "html");
        files
            .entry(&entry.file)
            .or_insert_with(BTreeMap::new)
            .entry(entry.page_index)
            .or_insert_with(Vec::new)
            .push(entry);
    }
    assert_eq!(files.len(), 12);
    let mut elapsed = Vec::new();
    for (file, pages) in files {
        assert_eq!(Path::new(file).file_name().unwrap(), file.as_str());
        let pdf = PdfDocument::open(
            fs::read(tests.join("unittest/pdfs/native_pdf_tables").join(file)).unwrap(),
        )
        .unwrap();
        for (index, entries) in pages {
            // 旧评估器使用 get_chars() 的普通字符。增强几何多出的字宽会改变空格判定。
            let source = pdf.page(index).unwrap();
            let geometry =
                docvortex_pdf::PdfPageTextGeometry::from_chars(source.get_chars(false).unwrap());
            let page = prepare_table_page(
                &source,
                super::TablePageOptions {
                    geometry: Some(&geometry),
                    ..Default::default()
                },
            )
            .unwrap();
            let [w, h] = page.page_size.map(f64::trunc);
            for entry in entries {
                let id = format!("{file} page={index} table={}", entry.table_index);
                let bbox = entry.bbox_points.unwrap_or_else(|| {
                    let [x0, y0, x1, y1] = entry.bbox.unwrap();
                    [x0 * w, y0 * h, x1 * w, y1 * h]
                });
                let start = Instant::now();
                let evaluated = engine::evaluate(Region::new(&page, bbox, 0)).unwrap();
                let table =
                    engine::materialize(evaluated).unwrap_or_else(|| panic!("no table: {id}"));
                elapsed.push(start.elapsed());
                let spans: Vec<_> = table
                    .cells
                    .iter()
                    .filter(|c| c.rowspan > 1 || c.colspan > 1)
                    .map(|c| [c.row, c.col, c.rowspan, c.colspan])
                    .collect();
                let text = table
                    .cells
                    .iter()
                    .map(|c| c.content.as_str())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert_eq!((table.rows, table.cols), (entry.rows, entry.cols), "{id}");
                assert_eq!(spans, entry.span_signature, "{id}");
                assert_eq!(
                    hex::encode(Sha256::digest(text.as_bytes())),
                    entry.text_sha256,
                    "{id}"
                );
            }
        }
    }
    elapsed.sort_unstable();
    println!(
        "139 tables, p95 {:?}",
        elapsed[(elapsed.len() * 95).div_ceil(100) - 1]
    );
}
