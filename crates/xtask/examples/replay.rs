//! 直接调用 Rust SDK 重放冻结输入。参照模型仅用于独立的后处理路径。
use anyhow::{Context, Result, ensure};
use clap::{Parser, ValueEnum};
use docvortex::{
    AnalysisResult, AssetStore, DocumentResult, JsonOptions, ModelJson, ParseOptions, PdfDocument,
    PostprocessOptions, Source, VERSION, extract_metadata, load_bundle, parse,
    postprocess_document,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Mode {
    Parse,
    Postprocess,
    Metadata,
}

#[derive(Parser)]
struct Command {
    #[arg(long, default_value = "output/oracle")]
    oracle: PathBuf,
    #[arg(long)]
    output: PathBuf,
    #[arg(long, value_enum, default_value = "parse")]
    mode: Mode,
    #[arg(long)]
    case: Vec<String>,
    #[arg(long, value_delimiter = ',')]
    suffix: Vec<String>,
    #[arg(long)]
    errors: bool,
}

/// 读取 JSON，附带源路径以定位冻结输入损坏。
fn read(path: impl AsRef<Path>) -> Result<Value> {
    let path = path.as_ref();
    Ok(serde_json::from_slice(
        &fs::read(path).with_context(|| path.display().to_string())?,
    )?)
}
/// 计算完整素材或输入摘要。
fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
/// 按名称保存全部素材摘要。
fn hashes(store: &AssetStore) -> BTreeMap<&str, String> {
    store.iter().map(|(k, v)| (k, sha(v))).collect()
}
/// 整体记录可回放字段，不转写原始类型或扩展。
fn result_record(result: &DocumentResult) -> Result<Value> {
    Ok(
        json!({"model":result.model_json.as_ref().context("missing model")?.to_dict(JsonOptions::FULL),
    "middle":result.middle_json.to_dict(JsonOptions::FULL),"assets":hashes(&result.assets),"diagnostics":result.diagnostics}),
    )
}
/// 每次保存后从零载入并验证语义、诊断和原有素材内容。
fn bundle(result: &DocumentResult, dir: &Path) -> Result<()> {
    let dst = dir.join("bundle");
    result.save_bundle(&dst, false)?;
    let restored = load_bundle(dst)?;
    ensure!(
        result.middle_json == restored.middle_json && result.diagnostics == restored.diagnostics
    );
    for (name, data) in result.assets.iter() {
        ensure!(restored.assets.require(name)? == data)
    }
    Ok(())
}
/// 载入真实模型及诊断，在未提供外置图像的条件下重新物化。
fn postprocess(input: &mut Value, dir: &Path) -> Result<Value> {
    let mut analysis = AnalysisResult::from(ModelJson::from_dict(input["model"].take())?);
    analysis.diagnostics = serde_json::from_value(input["diagnostics"].clone())?;
    let result = postprocess_document(
        analysis,
        PostprocessOptions {
            keep_model_json: true,
            ..Default::default()
        },
    )?;
    let record = result_record(&result)?;
    bundle(&result, dir)?;
    Ok(record)
}
/// 按原版提供的字节或路径构造调用，不根据真实预期调整输入提示。
fn request<'a>(path: &'a Path, data: &'a [u8], case: &Value) -> (Source<'a>, ParseOptions) {
    let mut options = ParseOptions {
        keep_model_json: true,
        ..Default::default()
    };
    let source = if case["named"] == true {
        Source::from(path)
    } else {
        options.file_suffix = case["suffix"].as_str().map(str::to_owned);
        Source::from(data)
    };
    let opts = &case["options"];
    for (key, target) in [
        ("parse_mode", &mut options.parse_mode),
        ("pdf_structure", &mut options.pdf_structure),
        ("page_range", &mut options.page_range),
    ] {
        if let Some(s) = opts[key].as_str() {
            *target = s.into()
        }
    }
    options.source_context =
        serde_json::from_value(case["context"].clone()).expect("invalid source context");
    (source, options)
}
/// 解析成功后独立调用只读属性接口，并验证借入的原生 PDF 仍可正常使用。
fn capture(path: &Path, case: &Value, dir: &Path, mode: Mode) -> Result<Value> {
    let payload = fs::read(path)?;
    ensure!(case["sha256"] == sha(&payload), "input hash mismatch");
    let (source, options) = request(path, &payload, case);
    let mut record = json!({});
    if mode == Mode::Parse {
        let result = match parse(source, options.clone()) {
            Ok(v) => v,
            Err(e) => return Ok(json!({"error":e})),
        };
        record = result_record(&result)?;
        bundle(&result, dir)?;
    }
    let (source, _) = request(path, &payload, case);
    let metadata = match extract_metadata(source, options.metadata_options()) {
        Ok(value) => value,
        Err(e) => return Ok(json!({"error":e})),
    };
    if mode == Mode::Metadata && case["suffix"] == "pdf" {
        let doc = PdfDocument::open(payload)?;
        let borrowed = extract_metadata(&doc, Default::default())?;
        ensure!(
            borrowed.metadata == metadata.metadata && borrowed.diagnostics == metadata.diagnostics
        );
        ensure!(doc.page_count() > 0);
        doc.metadata_field("Title")?;
    }
    record["metadata"] = metadata.metadata.to_dict(JsonOptions::FULL);
    record["metadata_diagnostics"] = json!(metadata.diagnostics);
    record["source_file_suffix"] = json!(metadata.source_file_suffix);
    Ok(record)
}
/// 对独立属性或后处理模式仅比较对应阶段字段，不将结果当作解析成功。
fn expected_fields(mut expected: Value, mode: Mode) -> Value {
    if mode == Mode::Metadata {
        expected["metadata"]["producer"]["version"] = VERSION.into();
        expected.as_object_mut().unwrap().retain(|k, _| {
            matches!(
                k.as_str(),
                "metadata" | "metadata_diagnostics" | "source_file_suffix"
            )
        });
    } else {
        expected
            .as_object_mut()
            .unwrap()
            .retain(|k, _| matches!(k.as_str(), "model" | "middle" | "assets" | "diagnostics"));
    }
    expected
}
/// 仅写入新的独立输出目录，允许按格式和用例选择回归范围。
fn main() -> Result<()> {
    let cmd = Command::parse();
    let manifest = read(cmd.oracle.join("inputs.json"))?;
    fs::create_dir_all(cmd.output.parent().unwrap())?;
    fs::create_dir(&cmd.output)?;
    let mut checks = vec![];
    let mut mismatches = vec![];
    let mut asset_count = 0;
    for (key, case) in manifest.as_object().unwrap() {
        let explicit = cmd.case.contains(key) || cmd.errors && key.starts_with("error-");
        let selected = cmd.suffix.iter().any(|s| case["suffix"] == *s);
        if !(explicit || selected || cmd.case.is_empty() && cmd.suffix.is_empty() && !cmd.errors) {
            continue;
        }
        let dir = cmd.output.join(key);
        let input = cmd
            .oracle
            .join("inputs")
            .join(case["path"].as_str().context("path")?);
        let mut expected = if cmd.mode != Mode::Parse {
            read(cmd.oracle.join("reference").join(key).join("record.json"))?
        } else {
            Value::Null
        };
        if cmd.mode != Mode::Parse && expected.get("error").is_some() {
            continue;
        }
        fs::create_dir(&dir)?;
        let record = if cmd.mode == Mode::Postprocess {
            postprocess(&mut expected.clone(), &dir)?
        } else {
            capture(&input, case, &dir, cmd.mode)?
        };
        fs::write(dir.join("record.json"), serde_json::to_vec(&record)?)?;
        asset_count += record["assets"].as_object().map_or(0, |m| m.len());
        if cmd.mode != Mode::Parse {
            expected = expected_fields(expected, cmd.mode);
            if expected != record {
                let keys = expected
                    .as_object()
                    .unwrap()
                    .keys()
                    .filter(|k| expected[*k] != record[*k])
                    .collect::<Vec<_>>();
                mismatches.push(json!([key, keys]));
            }
        }
        checks.push(key);
    }
    let summary = json!({"mode":format!("{:?}",cmd.mode),"cases":checks,"count":checks.len(),"assets":asset_count,"mismatches":mismatches});
    fs::write(
        cmd.output.join("summary.json"),
        serde_json::to_vec_pretty(&summary)?,
    )?;
    println!(
        "{:?}: {} cases, {} assets, differences {:?}",
        cmd.mode,
        checks.len(),
        asset_count,
        mismatches
    );
    ensure!(!checks.is_empty() && mismatches.is_empty());
    for k in cmd.case {
        ensure!(checks.contains(&&k), "Requested case not found: {k}")
    }
    Ok(())
}
