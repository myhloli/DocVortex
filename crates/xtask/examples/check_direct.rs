//! 重放 v0.11.2 二进制写入器接口、选项、素材解析调用与错误定位。
use anyhow::{Context, Result, ensure};
use docvortex_render::*;
use docvortex_schema::{Diagnostic, MiddleJson, invalid};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{cell::RefCell, fs, path::Path};

type Receipt = (
    Vec<Value>,
    Vec<Diagnostic>,
    docvortex_schema::Result<Vec<u8>>,
);

/// 根据录制的选项重建公开调用。回调只使用基线捕获的输入字节，不能访问参考导出物。
fn replay(case: &Value, assets: &Path) -> Result<Receipt> {
    let params = &case["params"];
    let mut source = params["middle_json"].clone();
    // 旧测试通过先构造有效模型再移除首块坐标来触发原版几何错误。
    let missing = case["suite"]
        .as_str()
        .is_some_and(|s| s.contains("incomplete_geometry"))
        && source["pages"][0]["blocks"][0]["bbox"].is_null();
    if missing {
        source["pages"][0]["blocks"][0]["bbox"] = json!([0., 0., 1., 1.])
    }
    let mut middle = MiddleJson::from_dict(source)?;
    if missing {
        middle.pages[0].blocks[0].bbox = None
    }
    let format: RenderFormat = case["suffix"].as_str().unwrap().parse()?;
    let calls = RefCell::new(Vec::new());
    let resolve = |path: &str| {
        let mut calls = calls.borrow_mut();
        let slot = calls.len();
        calls.push(json!(path));
        let recorded = &case["calls"][slot];
        if recorded["path"] != path {
            return Err(invalid("unexpected resolver call"));
        }
        if let Some(key) = recorded["sha256"].as_str() {
            let blob = fs::read(assets.join(key))?;
            assert_eq!(hex::encode(Sha256::digest(&blob)), key);
            Ok(blob)
        } else {
            Err(invalid(
                recorded["error"]["message"]
                    .as_str()
                    .unwrap_or("invalid resolver result"),
            ))
        }
    };
    let asset_resolver = case["resolver"]
        .as_bool()
        .unwrap()
        .then_some(&resolve as &AssetResolver);
    let options = match format {
        RenderFormat::Epub => RenderOptions::Epub(EpubRenderOptions {
            title: serde_json::from_value(params["title"].clone())?,
            authors: serde_json::from_value(params["authors"].clone())?,
            language: serde_json::from_value(params["language"].clone())?,
            identifier: serde_json::from_value(params["identifier"].clone())?,
            modified_at: params["modified_at"].as_str().map(str::parse).transpose()?,
            asset_resolver,
        }),
        RenderFormat::Docx => RenderOptions::Docx(DocxRenderOptions { asset_resolver }),
        RenderFormat::Pdf => RenderOptions::Pdf(PdfRenderOptions {
            layout: serde_json::from_value(params["layout"].clone())?,
            document_title: serde_json::from_value(params["document_title"].clone())?,
            asset_resolver,
        }),
        _ => unreachable!(),
    };
    let mut diagnostics = vec![];
    let bytes = match &options {
        RenderOptions::Pdf(opts) => {
            render_pdf_with_diagnostics(&middle, opts).map(|(bytes, logs)| {
                diagnostics = logs;
                bytes
            })
        }
        _ => render(&middle, format, Some(&options)).and_then(RenderOutput::into_bytes),
    };
    Ok((calls.into_inner(), diagnostics, bytes))
}

/// 记录每个调用的成功与错误，再交给独立的二进制回读程序作内容验收。
fn main() -> Result<()> {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    let extra = args == ["layout-cases"];
    let root = if extra {
        args[0] = "pdf".into();
        Path::new("output/exports/layout-cases")
    } else {
        Path::new("output/exports/direct")
    };
    let cases: Vec<Value> = serde_json::from_slice(&fs::read(root.join("cases.json"))?)?;
    let injected = if args.is_empty() || args.iter().any(|s| s == "pdf") {
        let rows: Vec<Value> = serde_json::from_slice(
            &fs::read(root.join("rust/injected/verified.json"))
                .context("run replay_failures with --include-ignored first")?,
        )?;
        ensure!(rows.len() == if extra { 1 } else { 3 });
        rows
    } else {
        vec![]
    };
    let mut injected_count = 0;
    let mut failed = 0;
    let mut count = 0;
    for suffix in ["epub", "docx", "pdf"]
        .into_iter()
        .filter(|v| args.is_empty() || args.iter().any(|a| a == v))
    {
        let dest = root.join("rust").join(suffix);
        fs::create_dir_all(&dest)?;
        let mut report = vec![];
        for case in cases.iter().filter(|c| c["suffix"] == suffix) {
            let key = case["id"].as_str().unwrap();
            let suite = case["suite"].as_str().unwrap().split("::").last().unwrap();
            let (calls, diagnostics, result) =
                if let Some(fault) = injected.iter().find(|r| r["id"] == key) {
                    let data = fs::read(root.join("rust/injected").join(key))?;
                    ensure!(hex::encode(Sha256::digest(&data)) == fault["sha256"]);
                    injected_count += 1;
                    (
                        serde_json::from_value(fault["calls"].clone())?,
                        serde_json::from_value(fault["diagnostics"].clone())?,
                        Ok(data),
                    )
                } else {
                    replay(case, &root.join("assets")).context(suite.to_owned())?
                };
            let paths: Vec<_> = case["calls"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c["path"].clone())
                .collect();
            let mut diff = vec![];
            if calls != paths {
                diff.push(json!({"expected_calls":paths,"calls":calls}))
            }
            if case["diagnostics"] != json!(diagnostics) {
                diff.push(
                    json!({"expected_diagnostics":case["diagnostics"],"diagnostics":diagnostics}),
                )
            }
            let file = dest.join(key);
            let mut row = json!({"id":key,"suite":suite,"calls":calls,"diagnostics":diagnostics});
            match result {
                Ok(bytes) => {
                    if !case["error"].is_null() {
                        diff.push(json!({"expected_error":case["error"]}));
                    }
                    row["sha256"] = json!(hex::encode(Sha256::digest(&bytes)));
                    fs::write(file, bytes)?;
                }
                Err(err) => {
                    if file.exists() {
                        fs::remove_file(file)?;
                    }
                    row["error"] = json!(err);
                    if suffix == "docx" {
                        let location = err
                            .docx
                            .as_ref()
                            .map(|e| json!([e.page_idx, e.block_index, e.block_type]));
                        let reference = &case["error"];
                        let expected = json!([
                            reference["page_idx"],
                            reference["block_index"],
                            reference["block_type"]
                        ]);
                        if reference["kind"] != "DocxRenderError"
                            || location.as_ref() != Some(&expected)
                        {
                            diff.push(json!({"expected":expected,"location":location}));
                        }
                        row["location"] = json!(location);
                    }
                    if case["error"]["message"] != err.message {
                        diff.push(json!({"error":err,"expected_error":case["error"]}));
                    }
                }
            }
            count += 1;
            if !diff.is_empty() {
                eprintln!("{suite} {}", json!(diff));
                failed += 1;
            }
            row["differences"] = Value::Array(diff);
            report.push(row);
        }
        fs::write(
            root.join("rust").join(format!("{suffix}.json")),
            serde_json::to_vec_pretty(&report)?,
        )?;
    }
    println!("{count} direct renders, {failed} differences");
    ensure!(injected_count == injected.len());
    ensure!(count > 0 && failed == 0);
    Ok(())
}
