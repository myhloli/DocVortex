//! 从源 TeX 进入正式 SDK，核对跨页长公式和后续正文。
use docvortex::*;
use serde_json::json;
use std::{fs, path::Path};

/// 不向解析器传入基线生成的 MathML、行号或中间结构。
#[test]
#[ignore = "需要 dev/display_pages.py 生成的长公式样本"]
fn display_papers() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../output/display-options/papers");
    let names: Vec<String> =
        serde_json::from_slice(&fs::read(root.join("names.json")).unwrap()).unwrap();
    assert_eq!(names.len(), 10);
    let mut reports = serde_json::Map::new();
    for name in names {
        let source = fs::read(root.join(format!("{name}.tex"))).unwrap();
        let result = parse(
            source.as_slice(),
            ParseOptions {
                file_suffix: Some("tex".to_owned()),
                ..Default::default()
            },
        )
        .unwrap();
        let pdf = result.render(RenderFormat::Pdf, None).unwrap();
        assert_eq!(pdf.mime_type, "application/pdf");
        assert!(pdf.content.starts_with(b"%PDF-") && pdf.assets.is_empty());
        reports.insert(
            name.clone(),
            json!({
                "diagnostics":pdf.diagnostics,
                "pages":result.to_dict()["pages"],
                "full":result.middle_json.to_dict(JsonOptions::FULL)["pages"]
            }),
        );
        fs::write(root.join(format!("{name}.rust.pdf")), pdf.content).unwrap();
    }
    fs::write(
        root.join("rust.json"),
        serde_json::to_vec_pretty(&reports).unwrap(),
    )
    .unwrap()
}
