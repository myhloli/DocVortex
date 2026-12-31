use docvortex::{ParseOptions, RenderFormat, load_bundle, parse, render_artifact, set_runtime_dir};
use std::{fs, path::Path};
/// 从原始字节解析，释放原件后统一调用所有渲染器，同时核对协议、素材和诊断未发生变化。
fn main() -> Result<(), Box<dyn std::error::Error>> {
    set_runtime_dir(std::path::PathBuf::from(
        std::env::args_os().nth(1).unwrap(),
    ))?;
    let cases = fs::read_to_string("files.txt")?;
    let mut outputs = 0;
    for line in cases.lines() {
        let (suffix, basename) = line.split_once('\t').unwrap();
        let input = Path::new("source").join(basename);
        let bytes = fs::read(&input)?;
        fs::remove_file(&input)?;
        let result = parse(
            bytes,
            ParseOptions {
                file_suffix: Some(suffix.to_owned()),
                keep_model_json: true,
                ..Default::default()
            },
        )?;
        assert!(!result.middle_json.pages.is_empty());
        assert!(
            !result
                .middle_json
                .extensions
                .contains_key("source_file_suffix")
        );
        assert!(
            !result
                .model_json
                .as_ref()
                .unwrap()
                .extensions
                .contains_key("source_file_suffix")
        );
        let before = result.clone();
        let target = Path::new("products").join(suffix);
        for kind in RenderFormat::ALL {
            let output = render_artifact(&result.middle_json, kind, Some(&result.assets), None)?;
            assert!(!output.content.is_empty());
            assert_eq!(output.output_format, kind);
            assert_eq!(output.mime_type, kind.mime_type());
            output.write(target.join(kind.as_str()).join("primary"), false)?;
            assert_eq!(result.middle_json, before.middle_json);
            assert_eq!(result.model_json, before.model_json);
            assert_eq!(result.diagnostics, before.diagnostics);
            assert!(result.assets.iter().eq(before.assets.iter()));
            outputs += 1;
        }
        fs::write(
            target.join("raw_model.json"),
            result
                .model_json
                .as_ref()
                .unwrap()
                .to_json(docvortex::JsonOptions::FULL)?,
        )?;
        fs::write(
            target.join("raw_middle.json"),
            result.middle_json.to_json(docvortex::JsonOptions::FULL)?,
        )?;
        let folder = target.join("bundle");
        result.save_bundle(&folder, false)?;
        let after = load_bundle(&folder)?;
        assert!(
            result.to_dict() == after.to_dict(),
            "middle differs in {suffix}"
        );
        assert!(result.model_json == before.model_json && result.middle_json == before.middle_json);
        assert!(result.assets.iter().eq(before.assets.iter()));
        let second = target.join("roundtrip");
        after.save_bundle(&second, false)?;
        let again = load_bundle(&second)?;
        assert!(
            after.model_json == again.model_json,
            "model after re-save differs in {suffix}"
        );
        assert!(
            after.middle_json == again.middle_json,
            "middle after re-save differs in {suffix}"
        );
        assert!(
            after
                .assets
                .iter()
                .collect::<std::collections::BTreeMap<_, _>>()
                == again
                    .assets
                    .iter()
                    .collect::<std::collections::BTreeMap<_, _>>(),
            "assets after re-save differ in {suffix}"
        );
        assert_eq!(after.diagnostics, again.diagnostics);
        assert_eq!(result.diagnostics, after.diagnostics);
        println!(
            "{suffix} {} pages {} original assets",
            after.middle_json.pages.len(),
            after.assets.iter().len()
        );
    }
    assert_eq!(outputs, 147);
    println!("21 x 7 outputs and 21 detached bundles verified");
    Ok(())
}
