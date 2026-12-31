//! 同一份文档在“直接渲染”和“素材物化后导出”两条路径上分别核对。
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use docvortex_common::assets::AssetStore;
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

/// 典型展示环境、单元格跨行与危险图片路径。
#[test]
fn controls() {
    assert!(
        assets::base_path("images\nunsafe")
            .unwrap_err()
            .message
            .contains("control")
    );
    assert!(assets::image_path("../a.png", "assets").is_none());
    assert!(assets::image_path("a.png", "%unsafe").is_none());
    assert_eq!(assets::base_path("C:\\").unwrap(), "C:/");
    assert_eq!(
        display(r"\begin{align*}x\end{align*}"),
        r"\begin{align*}x\end{align*}"
    );
    assert_eq!(
        escape("A\r\nB\x01#%", true),
        r"A\DocVortexLineBreak{}B�\#\%"
    );
}
/// 只访问隔离脚本中的本地回放数据。
fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../output/exports")
}
/// 记录源文件、纯文本和选项的逐字节差异；真实编译使用通过比对的 Rust 文件。
#[test]
#[ignore = "先执行 dev/latex_reference.py"]
fn reference() {
    let root = root();
    let cases: Vec<Value> =
        serde_json::from_slice(&fs::read(root.join("latex-cases.json")).unwrap()).unwrap();
    let mut diff = vec![];
    for (i, case) in cases.iter().enumerate() {
        let args = &case["args"];
        let middle = MiddleJson::from_dict(args["middle_json"].clone()).unwrap();
        let options = LatexRenderOptions {
            asset_base_path: args["asset_base_path"].as_str().unwrap().into(),
            document_title: args["document_title"].as_str().map(str::to_owned),
        };
        let actual = render_latex(&middle, &options).unwrap();
        if actual != case["expected"] {
            let expected = case["expected"].as_str().unwrap();
            let position = actual
                .chars()
                .zip(expected.chars())
                .take_while(|(a, b)| a == b)
                .count();
            let sample = |s: &str| {
                s.chars()
                    .skip(position.saturating_sub(25))
                    .take(130)
                    .collect::<String>()
            };
            diff.push(json!([
                i,
                case["suites"],
                position,
                sample(expected),
                sample(&actual)
            ]))
        }
        if actual.contains("中文 TeX Live") {
            let folder = root.join("latex-compile");
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("main.tex"), actual).unwrap()
        }
    }
    fs::write(
        root.join("latex-report.json"),
        serde_json::to_vec_pretty(&json!({"cases":cases.len(),"differences":diff})).unwrap(),
    )
    .unwrap();
    assert!(cases.len() >= 157 && diff.is_empty(), "{diff:?}");
}
/// 检查 WEBP 到 PNG 后每个像素、透明通道、冲突名称和正文中的每个引用。
#[test]
#[ignore = "先执行 dev/latex_reference.py"]
fn webp() {
    let cases: Vec<Value> =
        serde_json::from_slice(&fs::read(root().join("latex-webp.json")).unwrap()).unwrap();
    assert_eq!(cases.len(), 8);
    for case in cases {
        let mut doc = MiddleJson::from_dict(case["middle"].clone()).unwrap();
        let load = |key: &str| {
            AssetStore::from_files(
                case[key]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| (k, STANDARD.decode(v.as_str().unwrap()).unwrap())),
            )
            .unwrap()
        };
        let original = load("assets");
        let expected = load("out");
        let assets = prepare_images(&mut doc, original.clone()).unwrap();
        assert_eq!(
            assets.paths().collect::<Vec<_>>(),
            expected.paths().collect::<Vec<_>>()
        );
        for (path, bytes) in expected.iter() {
            let actual = assets.require(path).unwrap();
            if bytes == b"occupied" {
                assert_eq!(actual, bytes);
                continue;
            }
            let rgba = |b: &[u8]| {
                image::load_from_memory_with_format(b, image::ImageFormat::Png)
                    .unwrap()
                    .to_rgba8()
            };
            assert_eq!(rgba(actual), rgba(bytes))
        }
        assert_eq!(
            render_latex(&doc, &Default::default()).unwrap(),
            case["text"]
        );
        assert_eq!(original.len(), 3);
    }
}
