//! 逐个读取旧版独立包，比较 SDK 实际输出字节、媒体类型、所有旁文件和诊断。
use anyhow::{Result, ensure};
use docvortex::{load_bundle, render::*};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

/// 从已冻结的测试配置中还原调用参数，不从预期正文生成目标内容。
fn parameters(
    name: &str,
    config: &Value,
) -> Result<(RenderFormat, Option<RenderOptions<'static>>)> {
    let base = config["base_url"].as_str().unwrap().to_owned();
    let delimiters = serde_json::from_value(config["delimiters"].clone())?;
    Ok(match name {
        "default.md" => (RenderFormat::Markdown, None),
        "default.json" => (RenderFormat::StructuredContent, None),
        "default.html" => (RenderFormat::Html, None),
        "full.md" => (
            RenderFormat::Markdown,
            Some(RenderOptions::Markdown(MarkdownRenderOptions {
                mode: RenderMode::Full,
                asset_base_url: base,
                latex_delimiters: delimiters,
                image_renderer: None,
            })),
        ),
        "full.json" => (
            RenderFormat::StructuredContent,
            Some(RenderOptions::StructuredContent(
                StructuredContentRenderOptions {
                    asset_base_url: base,
                    latex_delimiters: delimiters,
                },
            )),
        ),
        "full.html" => (
            RenderFormat::Html,
            Some(RenderOptions::Html(HtmlRenderOptions {
                mode: RenderMode::Full,
                asset_base_url: base,
                include_source_map: true,
                standalone: false,
                ..Default::default()
            })),
        ),
        "mapped.html" => (
            RenderFormat::Html,
            Some(RenderOptions::Html(HtmlRenderOptions {
                document_title: Some("报告 <表> & \"title\"".into()),
                include_source_map: true,
                ..Default::default()
            })),
        ),
        _ => anyhow::bail!("Unknown variant: {name}"),
    })
}
/// 计算旁文件摘要，避免在报告中写入原始图片。
fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
/// 记录首个不同字符及其两侧上下文。
fn difference(a: &[u8], b: &[u8]) -> Value {
    let expected = String::from_utf8_lossy(a);
    let actual = String::from_utf8_lossy(b);
    let pos = expected
        .chars()
        .zip(actual.chars())
        .take_while(|(x, y)| x == y)
        .count();
    let sample = |s: &str| {
        s.chars()
            .skip(pos.saturating_sub(72))
            .take(220)
            .collect::<String>()
    };
    json!([pos, sample(&expected), sample(&actual)])
}
/// 完整检查不能跳过任何已声明的案例和变体。单格式筛选只用于定位问题。
fn main() -> Result<()> {
    let root = Path::new("output/render");
    let config: Value = serde_json::from_slice(&fs::read(root.join("manifest.json"))?)?;
    let selected = std::env::args().skip(1).collect::<Vec<_>>();
    let mut count = 0;
    let mut asset_count = 0;
    let mut differences = vec![];
    for key in config["keys"].as_array().unwrap() {
        let key = key.as_str().unwrap();
        let dir = root.join(key);
        let records: Value = serde_json::from_slice(&fs::read(dir.join("manifest.json"))?)?;
        let doc = load_bundle(
            Path::new("output/oracle/reference")
                .join(key)
                .join("bundle"),
        )?;
        let before = doc.middle_json.clone();
        for variant in config["variants"].as_array().unwrap() {
            let name = variant.as_str().unwrap();
            if !selected.is_empty() && !selected.iter().any(|suffix| name.ends_with(suffix)) {
                continue;
            }
            let (format, options) = parameters(name, &config)?;
            let expect = fs::read(dir.join(name))?;
            let record = &records[name];
            ensure!(record["sha256"] == digest(&expect) && record["size"] == expect.len());
            count += 1;
            let artifact = doc.render(format, options.as_ref())?;
            ensure!(artifact.output_format == format);
            let mut sidecars = json!({});
            for (name, data) in artifact.assets.iter() {
                sidecars[name] = json!(digest(data));
                asset_count += 1;
            }
            let info = json!({"mime":artifact.mime_type,"diagnostics":artifact.diagnostics,"assets":sidecars,"size":artifact.content.len(),"sha256":digest(&artifact.content)});
            if info != *record || artifact.content != expect {
                fs::write(dir.join(format!("{name}.rust")), &artifact.content)?;
                let fields = info
                    .as_object()
                    .unwrap()
                    .keys()
                    .filter(|k| record[*k] != info[*k])
                    .collect::<Vec<_>>();
                differences.push(json!([
                    key,
                    name,
                    fields,
                    difference(&expect, &artifact.content)
                ]))
            }
        }
        ensure!(before == doc.middle_json);
    }
    let report =
        json!({"outputs":count,"assets":asset_count,"filter":selected,"differences":differences});
    let filename = if selected.is_empty() {
        "sdk-report.json"
    } else {
        "sdk-filtered-report.json"
    };
    fs::write(root.join(filename), serde_json::to_vec_pretty(&report)?)?;
    println!(
        "{count} outputs {asset_count} assets, {} differences",
        differences.len()
    );
    ensure!(count > 0 && !selected.is_empty() || count == 728);
    ensure!(differences.is_empty());
    Ok(())
}
