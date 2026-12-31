//! 真实调用原生 SDK 路径，逐件验证元数据、原始模型、语义正文、素材、诊断及异常。
#[path = "shared/media.rs"]
mod media;
use anyhow::{Context, Result, ensure};
use docvortex::{self as dv, DocumentError, ErrorKind, JsonOptions, ParseOptions, Source, formats};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

/// 任何基线或来源文件变化都需要重新确认样本。
fn sha(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
/// 从结构化格式错误还原对照端公开异常类型和参数。
fn error(e: &DocumentError) -> Value {
    use dv::schema::FormatException::*;
    let mut v = json!(e);
    v["kind"] = if let Some(kind) = e.format {
        if !matches!(
            kind,
            MhtmlParseError
                | MhtmlResourceLimitError
                | LegacyOfficeMalformedError
                | LegacyOfficeEncryptedError
                | LegacyOfficeMissingPartError
                | LegacyOfficeResourceLimitError
                | LegacyOfficeImageLimitError
        ) {
            v["code"] = Value::Null
        }
        if kind == NotZipFile {
            json!("_NotZipFile")
        } else {
            json!(format!("{kind:?}"))
        }
    } else {
        json!(match e.kind {
            ErrorKind::InvalidRequest => "InvalidRequestError",
            ErrorKind::ResourceLimit => "ResourceLimitError",
            ErrorKind::InvalidData => {
                v["code"] = Value::Null;
                "ValueError"
            }
            _ => "DocumentError",
        })
    };
    v
}
/// 分开重放三类调用。模型接口不经过元数据与语义后处理。
fn run(request: &Value, source: Source<'_>, data: &[u8]) -> dv::Result<Value> {
    let params = &request["params"];
    let mut opts = ParseOptions {
        file_suffix: params["file_suffix"].as_str().map(String::from),
        source_context: serde_json::from_value(params["source_context"].clone())?,
        ..Default::default()
    };
    for (k, v) in [
        ("page_range", &mut opts.page_range),
        ("pdf_structure", &mut opts.pdf_structure),
        ("parse_mode", &mut opts.parse_mode),
    ] {
        if let Some(s) = params[k].as_str() {
            *v = s.into()
        }
    }
    match request["op"].as_str().unwrap() {
        "predict" => {
            let pages: formats::RawPages = match opts.file_suffix.as_deref().unwrap() {
                "epub" => formats::epub::EpubModel.predict(data)?,
                "html" => formats::html::HtmlModel.predict(data, opts.source_context.as_ref())?,
                "ofd" => dv::ofd::OfdModel::default().predict(data)?,
                "docx" => dv::office::DocxModel.predict(data)?,
                "pptx" => dv::office::PptxModel.predict(data)?,
                "xlsx" => dv::office::XlsxModel.predict(data)?,
                "xls" => dv::office::XlsModel.predict(data)?,
                "ppt" => dv::office::PptModel.predict(data)?,
                "doc" => dv::office::DocModel.predict(data)?,
                "rtf" => dv::office::RtfModel.predict(data)?,
                "odt" => dv::office::OdtModel.predict(data)?,
                "ods" => dv::office::OdsModel.predict(data)?,
                "odp" => dv::office::OdpModel.predict(data)?,
                "csv" => formats::csv::convert_csv(data, false)?,
                _ => return Err(dv::schema::invalid("未登记的直接模型")),
            };
            Ok(json!({"pages":pages}))
        }
        "extract_metadata" => {
            let result = if let Some(mock) = request.get("ole_failure") {
                use base64::{Engine, engine::general_purpose::STANDARD};
                let raw = STANDARD.decode(mock["summary"].as_str().unwrap()).unwrap();
                let message = mock["exception"].as_str().unwrap();
                dv::validation::metadata_using(source, opts.metadata_options(), |input| {
                    dv::office::ole::Ole::open(&input.data)?;
                    dv::office::read_ole_property_streams(
                        input.suffix,
                        &raw,
                        Err(dv::schema::invalid(message)),
                    )
                })?
            } else {
                dv::extract_metadata(source, opts.metadata_options())?
            };
            Ok(
                json!({"diagnostics":result.diagnostics,"metadata":result.metadata.to_dict(JsonOptions::FULL),"source_file_suffix":result.source_file_suffix}),
            )
        }
        "analyze" => {
            let result = if let Some(mock) = request.get("metadata_failure") {
                assert_eq!(mock["kind"], "DocumentError");
                let err = DocumentError::new(
                    mock["code"].as_str().unwrap(),
                    mock["message"].as_str().unwrap(),
                    mock["param"].as_str(),
                );
                dv::validation::analyze_using(source, opts, |_| Err(err))?
            } else if let Some(fixture) = request.get("pdf_fixture") {
                dv::analyzers::pdf::validation::with_intervention(fixture, || {
                    dv::analyze(source, opts)
                })?
            } else {
                dv::analyze(source, opts)?
            };
            let mut row = json!({"model":result.model_json.to_dict(JsonOptions::FULL),"diagnostics":result.diagnostics});
            match dv::postprocess_document(result, Default::default()) {
                Ok(doc) => {
                    row["middle"] = doc.middle_json.to_dict(JsonOptions::FULL);
                    if request["exports"] == true {
                        for fmt in [dv::RenderFormat::Markdown, dv::RenderFormat::Html] {
                            let artifact = doc.render(fmt, None)?;
                            let assets = artifact
                                .assets
                                .iter()
                                .map(|(k, b)| (k, sha(b)))
                                .collect::<BTreeMap<_, _>>();
                            row["exports"][fmt.as_str()] = json!({"content":std::str::from_utf8(&artifact.content).unwrap(),
                                "mime":artifact.mime_type,"assets":assets,"diagnostics":artifact.diagnostics});
                        }
                    }
                    row["assets"] = json!(
                        doc.assets
                            .iter()
                            .map(|(k, b)| (k, sha(b)))
                            .collect::<BTreeMap<_, _>>()
                    );
                }
                Err(e) => row["post_error"] = error(&e),
            }
            Ok(row)
        }
        _ => unreachable!(),
    }
}
/// 只转换本次 SDK 生产者版本，保留原文自身的版本声明、空值及未知字段。
fn version(expected: &mut Value, actual: &Value) -> Result<()> {
    for key in [
        "/result/model/metadata/producer",
        "/result/middle/metadata/producer",
        "/result/metadata/producer",
    ] {
        if let Some(p) = expected.pointer_mut(key) {
            ensure!(
                p["name"] == "docvortex" && p["version"] == "0.11.2",
                "{key}: {p}"
            );
            if let Some(q) = actual.pointer(key) {
                ensure!(q["version"] == dv::VERSION);
            }
            p["version"] = json!(dv::VERSION);
        }
    }
    Ok(())
}
/// 旧版导出整份素材库。仅在 PDF 历史组中允许省略正文未引用、且原始摘要仍相同的旁文件。
fn check_unused_assets(expected: &mut Value, actual: &Value) -> Result<()> {
    for format in ["html", "markdown"] {
        let previous = &mut expected["result"]["exports"][format];
        let current = &actual["result"]["exports"][format];
        ensure!(previous["content"] == current["content"]);
        let text = current["content"].as_str().context("缺少导出正文")?;
        let files = current["assets"].as_object().context("缺少导出素材清单")?;
        let original = previous["assets"]
            .as_object_mut()
            .context("缺少原版素材清单")?;
        original.retain(|name, hash| {
            let basename = name.rsplit('/').next().unwrap_or(name);
            files.contains_key(name)
                || text.contains(basename)
                || actual["result"]["assets"][name] != *hash
        });
    }
    Ok(())
}

/// 每次执行都重新检查原始输入摘要，成功样本无需保存重复的完整正文。
fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let group = args.next().context("缺少测试组")?;
    let selection: BTreeSet<_> = args.map(|s| s.to_ascii_lowercase()).collect();
    let base = Path::new("output/native");
    let path = base.join(&group);
    let output = path.join("rust");
    fs::create_dir_all(&output)?;
    let items: Vec<Value> = serde_json::from_slice(&fs::read(path.join("index.json"))?)?;
    let mut counts = BTreeMap::<String, usize>::new();
    let mut failures = vec![];
    let media = if group == "ofd-real" || group == "ofd" {
        media::Media::load("output/native/ofd-real/media-equivalents.json")?
    } else if matches!(group.as_str(), "office-iwork" | "office-cross") {
        media::Media::load(&format!("output/native/{group}/media-equivalents.json"))?
    } else if group.starts_with("office") || group == "metadata" {
        media::Media::load("output/native/office-parts/media-equivalents.json")?
    } else {
        Default::default()
    };
    let mut aligned = 0;
    for (i, row) in items.iter().enumerate() {
        let kind = row["group"].as_str().unwrap().to_ascii_lowercase();
        if !selection.is_empty()
            && !selection.contains(&kind)
            && !selection.contains(&i.to_string())
            && !selection
                .iter()
                .any(|name| name.starts_with(&format!("{kind}.")))
        {
            continue;
        }
        let key = row["key"].as_str().unwrap();
        let bytes = fs::read(path.join(key))?;
        ensure!(sha(&bytes) == key);
        let mut expected: Value = serde_json::from_slice(&bytes)?;
        let mut request = expected.as_object_mut().unwrap().remove("request").unwrap();
        if !selection.is_empty()
            && !selection.contains(&kind)
            && !selection.contains(&i.to_string())
        {
            let op = match request["op"].as_str().unwrap() {
                "extract_metadata" => "meta",
                s => s,
            };
            if !selection.contains(&format!("{kind}.{op}")) {
                continue;
            }
        }
        let input = request["input"].as_str().unwrap().to_owned();
        let data = fs::read(base.join("inputs").join(&input))?;
        ensure!(sha(&data) == input);
        let borrowed = if request["params"]["pdf_document"] == true {
            Some(dv::PdfDocument::open(data.as_slice())?)
        } else {
            None
        };
        let source = if let Some(doc) = &borrowed {
            Source::from(doc)
        } else if let Some(ref s) = request["params"]["path"].as_str().map(String::from) {
            let original = Path::new(s);
            // 旧版回读测试会主动删除 TeX 和独立 HTML 源文件，仅为无旁文件的输入建立同名隔离副本。
            let replacement;
            // WPS 用例会覆盖同一路径的不同容器。每个输入在独立目录按原文件名重建并回读校验。
            let p = if matches!(kind.as_str(), "wps" | "et" | "dps")
                || !original.exists()
                    && (matches!(kind.as_str(), "tex" | "latex")
                        || group == "metadata" && !data.is_empty() && kind == "html")
            {
                if kind == "html" {
                    // 原测试在保存 Bundle 后删除 HTML。原始绝对 URI 决定锚点，隔离副本只提供字节。
                    let uri = url::Url::from_file_path(original)
                        .map_err(|_| anyhow::anyhow!("无法恢复原 URI"))?;
                    let context = json!({"source_uri":uri.as_str(),"local_resource_root":original.parent(),"transport_encoding":null});
                    request["params"]["source_context"] = context;
                }
                let dir = path.join("isolated").join(&input);
                fs::create_dir_all(&dir)?;
                replacement = dir.join(original.file_name().context("缺少源文件名")?);
                if !replacement.exists() {
                    fs::write(&replacement, &data)?;
                }
                replacement.as_path()
            } else {
                original
            };
            ensure!(
                fs::read(p).unwrap_or_default() == data,
                "输入路径内容已变化 {s}"
            );
            Source::from(p.to_path_buf())
        } else {
            Source::from(data.as_slice())
        };
        *counts
            .entry(format!("{}.{}", kind, request["op"].as_str().unwrap()))
            .or_default() += 1;
        // 被替换的工作簿和投影结束后的故障均由原测试注入，只在差分工具中重放。
        let replacement = if let Some(k) = request["normalized"].as_str() {
            let bytes = fs::read(base.join("inputs").join(k))?;
            ensure!(sha(&bytes) == k);
            Some(bytes)
        } else {
            None
        };
        let result = formats::validation::with_limits(
            serde_json::from_value(request["limits"].clone())?,
            || {
                let value = run(&request, source, &data)?;
                if let Some(bytes) = replacement {
                    let pkg = formats::package::Package::open(&bytes)?;
                    pkg.validate_ooxml()?;
                    dv::office::xlsx::book::load(&pkg, false)?;
                }
                if formats::limit("xlsx.projection.complete", 1) == 0 {
                    return Err(dv::schema::invalid("controlled projection failure"));
                }
                Ok(value)
            },
        );
        if let Some(doc) = &borrowed {
            ensure!(
                doc.page(0)?.size()[0] > 0.0 && doc.bytes() == data,
                "宿主句柄失效"
            );
        }
        let actual = match result {
            Ok(v) => json!({"result":v}),
            Err(e) => json!({"error":error(&e)}),
        };
        version(&mut expected, &actual)?;
        if group == "pdf-history" && expected["result"]["exports"].is_object() {
            check_unused_assets(&mut expected, &actual)?;
        }
        aligned += media.align(&mut expected, &actual, false);
        if actual != expected {
            fs::write(output.join(key), serde_json::to_vec(&actual)?)?;
            failures.push(i);
        }
    }
    if aligned > 0 {
        println!("{aligned} media fields verified by paired readback")
    }
    let count = counts.values().sum::<usize>();
    println!(
        "{}: {count} calls, {} differences, {counts:?}",
        group,
        failures.len()
    );
    let label = if selection.is_empty() {
        "all".to_owned()
    } else {
        selection.into_iter().collect::<Vec<_>>().join("-")
    };
    fs::write(
        path.join(format!("report-{label}.json")),
        serde_json::to_vec_pretty(&json!({"count":count,"groups":counts,"failures":failures}))?,
    )?;
    ensure!(
        count > 0 && failures.is_empty(),
        "cases {:?}",
        &failures[..failures.len().min(15)]
    );
    Ok(())
}
