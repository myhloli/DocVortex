//! 从原 PDF 重新读取每页几何，逐项验证局部和全局映射。
use docvortex::{
    PdfDocument,
    layout::*,
    schema::{Extensions, RawBlock},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

/// 逐件核对输入摘要、原始尺寸、乱序选页和批次删除语义。
fn main() -> anyhow::Result<()> {
    let dir = Path::new("output/exports");
    let doc: Value = serde_json::from_slice(&fs::read(dir.join("layout.json"))?)?;
    assert_eq!(doc["types"], json!(MODEL_JSON_VISUAL_BLOCK_TYPES));
    let blocks: Vec<RawBlock> = serde_json::from_value(doc["blocks"].clone())?;
    let cases = doc["cases"].as_array().unwrap();
    let mut pages = 0;
    for row in cases {
        let bytes =
            fs::read(Path::new("output/oracle/inputs").join(row["path"].as_str().unwrap()))?;
        assert_eq!(hex::encode(Sha256::digest(&bytes)), row["sha256"]);
        let pdf = PdfDocument::open(bytes)?;
        let ids: Vec<usize> = serde_json::from_value(row["ids"].clone())?;
        pages += ids.len();
        let (raw, errors) = extract_layout_geometry(&pdf, None);
        assert_eq!(raw, row["raw"], "{}", row["case"]);
        assert_eq!(json!(errors), row["errors"]);
        let (mut selected, errors) = extract_layout_geometry(&pdf, Some(&ids));
        assert_eq!(selected, row["selected"]);
        assert_eq!(json!(errors), row["selected_errors"]);
        assert_eq!(selected, remap_layout_geometry(&raw, Some(&ids))?);
        let left = Extensions::from_iter([(LAYOUT_EXTENSION.to_owned(), selected.clone())]);
        attach_layout_image_rotations(&mut selected, &vec![blocks.clone(); ids.len()], Some(&ids))?;
        assert_eq!(selected, row["rotated"]);
        let right = Extensions::from_iter([(LAYOUT_EXTENSION.to_owned(), selected)]);
        let merged = merge_layout_extensions(
            &left,
            &right,
            Some(&ids.iter().step_by(2).copied().collect::<Vec<_>>()),
        )?;
        assert_eq!(json!(merged), row["merged"]);
        let cleared = merge_layout_extensions(
            &merged,
            &Extensions::new(),
            Some(&ids.iter().skip(1).step_by(2).copied().collect::<Vec<_>>()),
        )?;
        assert_eq!(json!(cleared), row["erased"]);
    }
    assert_eq!((cases.len(), pages), (34, 304));
    println!(
        "{} documents, {pages} pages, {} rotation candidates, all exact",
        cases.len(),
        blocks.len() * pages
    );
    Ok(())
}
