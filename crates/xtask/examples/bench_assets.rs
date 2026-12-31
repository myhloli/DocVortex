//! 只用于定位单文档阶段回退。每项独立重测，不能将这些诊断性子项相加作为端到端结论。
use anyhow::{Result, ensure};
use docvortex::{ModelJson, RenderFormat};
use docvortex_common::{
    assets::{
        AssetStore, materialize_owned_images, parse_image_data_uri_strict, rewrite_markup_sources,
    },
    files::resolve_export_target,
    postprocess::model_json_to_middle_json,
};
use docvortex_schema::{Block, BlockType};
use serde_json::{Value, json};
use std::{fs, hint::black_box, path::Path, time::Instant};

/// 只枚举与生产物化步骤一致的正文图片引用和直接载荷，不在这里解析 HTML 标签。
fn sources<'a>(b: &'a Block, tables: &mut Vec<&'a str>, uris: &mut Vec<&'a str>) {
    use BlockType::*;
    if matches!(b.kind, Code | CodeBody | AlgorithmBody) {
        return;
    }
    if matches!(b.kind, ImageBody | TableBody | ChartBody)
        && let Some(text) = b.text()
        && text.contains('<')
    {
        tables.push(text)
    }
    if let Some(uri) = b.image_base64.as_deref() {
        uris.push(uri)
    }
    for child in b.children() {
        sources(child, tables, uris)
    }
}

/// 保留每轮绝对耗时以区分标记扫描、解码与模型结构处理。不在计时内读取参照记录。
fn diagnose(base: &Path, name: &str) -> Result<Value> {
    let input = base.join("reference").join(name).join("record.json");
    let mut q: Value = serde_json::from_slice(&fs::read(input)?)?;
    let model = ModelJson::from_dict(q["model"].take())?;
    let middle = model_json_to_middle_json(&model)?;
    let (mut tables, mut uris) = (Vec::new(), Vec::new());
    for p in &middle.pages {
        for b in &p.blocks {
            sources(b, &mut tables, &mut uris)
        }
    }
    let mut inline = vec![];
    for html in &tables {
        rewrite_markup_sources(html, |s, _| {
            if s.starts_with("data:") {
                inline.push(s.to_owned())
            }
            Ok(None)
        })?;
    }
    uris.extend(inline.iter().map(String::as_str));
    let (resolved, assets) =
        materialize_owned_images(middle.clone(), AssetStore::default(), Default::default())?;
    let artifact =
        docvortex::render_artifact(&resolved, RenderFormat::Markdown, Some(&assets), None)?;
    ensure!(artifact.assets.len() == q["assets"].as_object().unwrap().len());
    let mut observations = vec![];
    for i in 0..16 {
        let start = Instant::now();
        let document = model_json_to_middle_json(&model)?;
        let structure = start.elapsed().as_secs_f64();
        let start = Instant::now();
        let actual = materialize_owned_images(document, AssetStore::new(), Default::default())?;
        let materialize = start.elapsed().as_secs_f64();
        ensure!(actual.0 == resolved && actual.1.iter().eq(assets.iter()));
        let start = Instant::now();
        for html in &tables {
            black_box(rewrite_markup_sources(html, |s, n| {
                black_box((s, n));
                Ok(None)
            })?);
        }
        let scan = start.elapsed().as_secs_f64();
        let start = Instant::now();
        for uri in &uris {
            black_box(parse_image_data_uri_strict(uri)?);
        }
        let decode = start.elapsed().as_secs_f64();
        let mut row =
            json!({"structure":structure,"materialize":materialize,"scan":scan,"decode":decode});
        if name == "pdf-027" {
            let root = base.join(format!("check-write-{}-{i}", std::process::id()));
            fs::create_dir(&root)?;
            let directory = root.join(name).join("staged");
            let dest = directory.join("out.md");
            let start = Instant::now();
            let saved = artifact.write(&dest, false)?;
            row["write"] = start.elapsed().as_secs_f64().into();
            ensure!(saved.asset_paths.len() == assets.len());
            let start = Instant::now();
            for _ in 0..3 {
                for key in assets.paths() {
                    black_box(resolve_export_target(&directory, key)?);
                }
            }
            row["three_path_checks_existing"] = start.elapsed().as_secs_f64().into();
            for (rel, bytes) in assets.iter() {
                ensure!(fs::read(directory.join(rel))? == bytes)
            }
            ensure!(fs::read(&dest)? == artifact.content);
            fs::remove_dir_all(root)?;
        }
        if i != 0 {
            observations.push(row)
        }
    }
    Ok(
        json!({"name":name,"tables":tables.len(),"html_bytes":tables.iter().map(|s|s.len()).sum::<usize>(),
              "table_images":inline.len(),"data_uris":uris.len(),"data_uri_bytes":uris.iter().map(|s|s.len()).sum::<usize>(),
              "assets":assets.len(),"asset_bytes":assets.iter().map(|(_,v)|v.len()).sum::<usize>(),"measurements":observations}),
    )
}

/// 使用相同的真实样本和只有外层插图的旧版 XLS 作为归因对照。
fn main() -> Result<()> {
    let base = Path::new("output/M8-benchmark");
    let rows = ["real-xls", "real-xlsx", "real-ofd", "pdf-027"]
        .iter()
        .map(|name| diagnose(base, name))
        .collect::<Result<Vec<_>>>()?;
    println!("{}", serde_json::to_string_pretty(&rows)?);
    Ok(())
}
