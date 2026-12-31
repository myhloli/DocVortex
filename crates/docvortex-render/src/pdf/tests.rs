//! 故障仅在单元测试中注入，产品和独立 SDK 不含测试开关或用例识别逻辑。
use super::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{cell::RefCell, fs, path::Path};

/// 同一条不匹配链接多次触发时结构化结果仅保留第一次。不同页码仍须独立记录。
#[test]
fn diagnostics_keep_first_occurrence_per_page() {
    let first = Diagnostic::new("pdf_unmatched_link", "example", Some(4));
    let second = Diagnostic::new("pdf_unmatched_link", "example", Some(2));
    let mut items = Diagnostics::new();
    items.insert(first.clone());
    items.insert(second.clone());
    items.insert(first.clone());
    assert_eq!(items.into_vec(), [first, second]);
}

/// 真实构造超过像素预算的 1 位灰度图，验证只读头即可拒绝。
fn too_large() -> Vec<u8> {
    let mut bytes = vec![];
    {
        let mut encoder = png::Encoder::new(&mut bytes, 4001, 4000);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::One);
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&vec![0; 501 * 4000])
            .unwrap();
    }
    bytes
}
/// 在原用例的相同位置注入公式后端失败，图片超限使用真实 PNG 代替旧版的模拟尺寸。
#[test]
#[ignore = "需要固定的二进制导出语料"]
fn replay_failures() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../output/exports/direct");
    let cases: Vec<Value> =
        serde_json::from_slice(&fs::read(root.join("cases.json")).unwrap()).unwrap();
    let dest = root.join("rust/injected");
    fs::create_dir_all(&dest).unwrap();
    let mut reports = vec![];
    for case in &cases {
        if case["suffix"] != "pdf" {
            continue;
        }
        let suite = case["suite"].as_str().unwrap().rsplit("::").next().unwrap();
        let error = match suite {
            "test_formula_image_fallback_is_reported" => Some("test unsupported formula"),
            "test_pdf_formula_failures_fall_back_to_visible_latex" => {
                Some("synthetic formula failure")
            }
            "test_pdf_oversized_image_uses_placeholder_before_pixel_decode" => None,
            _ => continue,
        };
        let params = &case["params"];
        let calls = RefCell::new(vec![]);
        let load = |path: &str| {
            let slot = calls.borrow().len();
            let captured = &case["calls"][slot];
            assert_eq!(captured["path"], path);
            calls.borrow_mut().push(path.to_owned());
            let key = captured["sha256"].as_str().unwrap();
            let bytes = fs::read(root.join("assets").join(key)).unwrap();
            assert_eq!(hex::encode(Sha256::digest(&bytes)), key);
            Ok(if error.is_none() { too_large() } else { bytes })
        };
        let doc = MiddleJson::from_dict(params["middle_json"].clone()).unwrap();
        let options = PdfRenderOptions {
            layout: serde_json::from_value(params["layout"].clone()).unwrap(),
            asset_resolver: case["resolver"]
                .as_bool()
                .unwrap()
                .then_some(&load as &crate::AssetResolver),
            document_title: serde_json::from_value(params["document_title"].clone()).unwrap(),
        };
        let mut cache = math::FormulaCache::default();
        cache.failure = error;
        let (bytes, diagnostics) = generate(&doc, &options, cache, None).unwrap();
        assert_eq!(json!(diagnostics), case["diagnostics"]);
        let id = case["id"].as_str().unwrap();
        fs::write(dest.join(id), &bytes).unwrap();
        reports.push(json!({"id":id,"calls":calls.into_inner(),"diagnostics":diagnostics,"sha256":hex::encode(Sha256::digest(&bytes))}));
    }
    assert_eq!(reports.len(), 3);
    fs::write(
        dest.join("verified.json"),
        serde_json::to_vec(&reports).unwrap(),
    )
    .unwrap();
}
/// 确认数学字体中的小写花体可用，缺字不能直接遗失整个表达式。
#[test]
fn script_letters() {
    for source in [
        r"\mathscr{abcdefghijklmnopqrstuvwxyz}",
        "𝒶𝒷𝒸𝒹ℯ𝒻ℊ𝒽𝒾𝒿𝓀𝓁𝓂𝓃ℴ𝓅𝓆𝓇𝓈𝓉𝓊𝓋𝓌𝓍𝓎𝓏",
    ] {
        let svg = crate::formula::vector(source, false, 10.5, "#1f2937").unwrap();
        assert!(svg.contains("<path"), "{svg}");
        math::FormulaCache::default()
            .get(source, false, 10.5)
            .unwrap();
    }
}

/// 在表格已经写入局部画布后再报错，确保最终页面只保留原版约定的回退素材。
#[test]
#[ignore = "需要 dev/layout_cases.py 采集的表格故障注入"]
fn replay_table_failure() {
    /// 画出可查找文字后才返回错误，避免测试只覆盖空内容构造失败。
    fn broken(probe: &mut Canvas) -> Result<()> {
        probe.text(
            canvas::Pos::new(1., 10.),
            "PARTIAL TABLE",
            fonts::Font::Body,
            10.,
            [0; 3],
        )?;
        Err(invalid("drawing rejected"))
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../output/exports/layout-cases");
    let cases: Vec<Value> =
        serde_json::from_slice(&fs::read(root.join("cases.json")).unwrap()).unwrap();
    let matches = cases
        .iter()
        .filter(|case| {
            case["suite"]
                .as_str()
                .unwrap()
                .ends_with("::test_drawing_failure_is_detected_before_final_canvas")
        })
        .collect::<Vec<_>>();
    assert_eq!(matches.len(), 1);
    let case = matches[0];
    assert!(case["calls"].as_array().unwrap().is_empty());
    let params = &case["params"];
    let doc = MiddleJson::from_dict(params["middle_json"].clone()).unwrap();
    let mut ctx = Context::new(&doc, None, true);
    ctx.table_probe = Some(broken);
    let mut canvas = Canvas::new();
    original::render(
        &mut ctx,
        &doc,
        &read_layout_geometry(&doc).unwrap(),
        &mut canvas,
    )
    .unwrap();
    let bytes = canvas
        .finish(&title(&doc, params["document_title"].as_str()), true)
        .unwrap();
    let logs = ctx.diagnostics.into_vec();
    assert_eq!(json!(logs), case["diagnostics"]);
    let id = case["id"].as_str().unwrap();
    let dest = root.join("rust/injected");
    fs::create_dir_all(&dest).unwrap();
    fs::write(dest.join(id), &bytes).unwrap();
    let rows = json!([{"id":id,"calls":[],"diagnostics":logs,"sha256":hex::encode(Sha256::digest(&bytes))}]);
    fs::write(
        dest.join("verified.json"),
        serde_json::to_vec(&rows).unwrap(),
    )
    .unwrap();
}
