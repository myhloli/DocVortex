//! M3 的 SDK 导出重放。文本和错误直接比对，容器保留给独立回读和逐页核验。
use anyhow::{Result, ensure};
use docvortex::{
    AssetStore, DocumentResult, RenderArtifact, embed_html_images, load_bundle, render::*,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

const VARIANTS: [&str; 8] = [
    "embedded.html",
    "default.tex",
    "custom.tex",
    "default.docx",
    "default.epub",
    "default.pdf",
    "reflow.pdf",
    "original.pdf",
];

/// 每种格式都从原始 Bundle 派生，禁止直接使用旧产物串接。
fn export(doc: &DocumentResult, name: &str) -> docvortex::Result<RenderArtifact> {
    let (format, options) = match name {
        "embedded.html" => {
            let html = doc.render(RenderFormat::Html, None)?;
            let content =
                embed_html_images(std::str::from_utf8(&html.content).unwrap(), &html.assets)?
                    .into_bytes();
            return Ok(RenderArtifact {
                content,
                assets: AssetStore::new(),
                ..html
            });
        }
        "default.tex" => (RenderFormat::Latex, None),
        "custom.tex" => (
            RenderFormat::Latex,
            Some(RenderOptions::Latex(LatexRenderOptions {
                asset_base_path: "文 档/images/".into(),
                document_title: Some("A & B_中文 100%".into()),
            })),
        ),
        "default.docx" => (RenderFormat::Docx, None),
        "default.epub" => (RenderFormat::Epub, None),
        "default.pdf" => (RenderFormat::Pdf, None),
        "reflow.pdf" => (
            RenderFormat::Pdf,
            Some(RenderOptions::Pdf(PdfRenderOptions {
                layout: PdfLayout::Reflow,
                document_title: Some("A & B_中文 100%".into()),
                ..Default::default()
            })),
        ),
        "original.pdf" => (
            RenderFormat::Pdf,
            Some(RenderOptions::Pdf(PdfRenderOptions {
                layout: PdfLayout::Original,
                ..Default::default()
            })),
        ),
        _ => unreachable!(),
    };
    doc.render(format, options.as_ref())
}
/// 给出可读的首处字符差异，而不是完整输出长文本和编码图片。
fn difference(a: &[u8], b: &[u8]) -> Value {
    let a = String::from_utf8_lossy(a);
    let b = String::from_utf8_lossy(b);
    let offset = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
    let sample = |s: &str| {
        s.chars()
            .skip(offset.saturating_sub(48))
            .take(164)
            .collect::<String>()
    };
    json!([offset, sample(&a), sample(&b)])
}
/// 复核固定产物和新素材的 SHA-256。
fn digest(v: &[u8]) -> String {
    hex::encode(Sha256::digest(v))
}
/// PNG 编码允许压缩差异，只有 TeX 导出的 WebP 转码副本按逐像素验收。
fn readback(expected: &[u8], actual: &[u8]) -> Result<Value> {
    let decode = |b: &[u8]| {
        image::load_from_memory_with_format(b, image::ImageFormat::Png).map(|i| i.into_rgba8())
    };
    let a = decode(expected)?;
    let b = decode(actual)?;
    let pixels = a.dimensions() == b.dimensions() && a.as_raw() == b.as_raw();
    Ok(json!({"rgba_equal":pixels,"width":a.width(),"height":a.height(),"rgba_sha256":digest(&a)}))
}
/// 从完整清单取全部输入，允许按变体筛选，不允许根据转换成功与否选取样例。
fn main() -> Result<()> {
    let root = Path::new("output/exports");
    let reference = root.join("reference");
    let candidate = root.join("rust");
    let config: Value = serde_json::from_slice(&fs::read("output/render/manifest.json")?)?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let variants = VARIANTS
        .into_iter()
        .filter(|name| args.is_empty() || args.iter().any(|s| name.ends_with(s)))
        .collect::<Vec<_>>();
    ensure!(!variants.is_empty() && config["keys"].as_array().unwrap().len() == 104);
    fs::create_dir_all(candidate.join("assets"))?;
    let mut differences = vec![];
    let mut transcoded = BTreeMap::<String, Value>::new();
    let mut reencoded = 0usize;
    let mut binaries = vec![];
    let mut rows = vec![];
    let mut errors = 0usize;
    let mut assets = 0usize;
    for key in config["keys"].as_array().unwrap() {
        let key = key.as_str().unwrap();
        let folder = candidate.join(key);
        fs::create_dir_all(&folder)?;
        let source = Path::new("output/oracle/reference")
            .join(key)
            .join("bundle");
        let doc = load_bundle(&source)?;
        let old: Value =
            serde_json::from_slice(&fs::read(reference.join(key).join("manifest.json"))?)?;
        let before = doc.middle_json.clone();
        for &name in &variants {
            let record = &old[name];
            if record.is_null() {
                // 基线长任务尚未结束时仍记录缺项并让全量验收失败，保存本轮候选供调试。
                differences.push(json!([key, name, "missing reference"]));
                let result = export(&doc, name);
                match result {
                    Ok(output) => {
                        fs::write(folder.join(name), &output.content)?;
                        rows.push(json!({"case":key,"name":name,"diagnostics":output.diagnostics,"sha256":digest(&output.content),"unverified":true}));
                    }
                    Err(e) => {
                        rows.push(json!({"case":key,"name":name,"error":e,"unverified":true}))
                    }
                }
                continue;
            }
            ensure!(
                record["source"] == digest(&fs::read(source.join("manifest.json"))?),
                "{key} {name} source mismatch"
            );
            let result = export(&doc, name);
            let mut info = json!({"case":key,"name":name});
            match result {
                Err(e) => {
                    info["error"] = json!(e);
                    let expected = &record["error"];
                    if (expected["kind"] == "ValueError"
                        && e.kind != docvortex::ErrorKind::InvalidData)
                        || expected["message"] != e.message
                        || expected["param"] != json!(e.param)
                        || (!expected["code"].is_null() && expected["code"] != e.code)
                    {
                        differences.push(json!([key, name, "error", expected, e]))
                    } else {
                        errors += 1
                    }
                }
                Ok(output) => {
                    fs::write(folder.join(name), &output.content)?;
                    info["sha256"] = json!(digest(&output.content));
                    info["bytes"] = json!(output.content.len());
                    info["mime"] = json!(output.mime_type);
                    info["diagnostics"] = json!(output.diagnostics);
                    info["assets"] = json!({});
                    for (path, bytes) in output.assets.iter() {
                        let hash = digest(bytes);
                        let target = candidate.join("assets").join(&hash);
                        if !target.exists() {
                            fs::write(target, bytes)?
                        }
                        info["assets"][path] = json!(hash);
                        assets += 1
                    }
                    if !record["error"].is_null() {
                        differences.push(json!([key, name, "expected rejection", record["error"]]))
                    } else {
                        let expected = fs::read(reference.join(key).join(name))?;
                        ensure!(
                            record["sha256"] == digest(&expected),
                            "{key} {name} reference changed"
                        );
                        for field in ["mime", "diagnostics"] {
                            if info[field] != record[field] {
                                differences.push(json!([key, name, field]))
                            }
                        }
                        let paths = record["assets"].as_object().unwrap();
                        if !paths.keys().map(String::as_str).eq(output.assets.paths()) {
                            differences.push(json!([key, name, "asset names or order"]));
                        }
                        for (path, bytes) in output.assets.iter() {
                            let Some(old) = paths.get(path).and_then(Value::as_str) else {
                                continue;
                            };
                            let new = info["assets"][path].as_str().unwrap();
                            if old == new {
                                continue;
                            }
                            if output.output_format == RenderFormat::Latex
                                && path.ends_with(".png")
                                && doc.assets.get(path)?.is_none()
                            {
                                let pair = format!("{old}:{new}");
                                if !transcoded.contains_key(&pair) {
                                    let expected = fs::read(reference.join("assets").join(old))?;
                                    ensure!(digest(&expected) == old);
                                    transcoded.insert(pair.clone(), readback(&expected, bytes)?);
                                }
                                if transcoded[&pair]["rgba_equal"] == true {
                                    reencoded += 1;
                                    continue;
                                }
                            }
                            differences.push(json!([key, name, "asset content", path, old, new]))
                        }
                        if output.output_format.packaged() {
                            binaries.push(json!([key, name]))
                        } else if output.content != expected {
                            differences.push(json!([
                                key,
                                name,
                                "text",
                                difference(&expected, &output.content)
                            ]))
                        }
                    }
                }
            }
            rows.push(info);
            ensure!(before == doc.middle_json, "document changed: {key}/{name}");
        }
    }
    let title = variants.join("_");
    let report = json!({"variants":variants,"cases":rows.len(),"assets":assets,"reencoded":reencoded,"transcoded":transcoded,"matching_errors":errors,"needs_binary_readback":binaries,"differences":differences});
    fs::write(
        candidate.join(format!("{title}.json")),
        serde_json::to_vec(&rows)?,
    )?;
    fs::write(
        candidate.join(format!("{title}.report.json")),
        serde_json::to_vec_pretty(&report)?,
    )?;
    println!(
        "{} calls, {errors} expected errors, {assets} assets, {} differences, {} for readback",
        rows.len(),
        differences.len(),
        binaries.len()
    );
    ensure!(rows.len() == 104 * variants.len() && differences.is_empty());
    Ok(())
}
