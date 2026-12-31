//! 仅使用 SDK 公共入口。脚本在另一进程计冷启动、采样内存和校验产物。
use docvortex::{
    ConvertOptions, ParseOptions, RenderFormat, analyze, convert, load_bundle, parse,
    postprocess_document,
};
use serde_json::{Value, json};
use std::{
    env,
    error::Error,
    fs,
    io::{Write, stdout},
    path::Path,
    time::Instant,
};
type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// 发出进程计时边界。主控读到第一行时停止冷启动计时。
fn signal() -> Result<()> {
    println!("ready");
    stdout().flush()?;
    Ok(())
}

/// 单文档打开、预热、分阶段分析与直接转换使用互相独立的结果。
fn document(dir: &Path, item: &Value, warm: bool) -> Result<Value> {
    let data = fs::read(item["path"].as_str().unwrap())?;
    let options = ParseOptions {
        file_suffix: Some(item["suffix"].as_str().unwrap().to_owned()),
        source_context: serde_json::from_value(item["context"].clone())?,
        parse_mode: item["parse_mode"].as_str().unwrap().to_owned(),
        ..Default::default()
    };
    let mut row = json!({});
    if warm {
        let start = Instant::now();
        let cold = parse(&data, options.clone())?;
        let cold_parse = start.elapsed().as_secs_f64();
        signal()?;
        let page_count = cold.middle_json.pages.len();
        drop(cold);
        let start = Instant::now();
        let model = analyze(&data, options.clone())?;
        let analyzed = start.elapsed().as_secs_f64();
        let result = postprocess_document(model, Default::default())?;
        let parsed = start.elapsed().as_secs_f64();
        let artifact = result.render(RenderFormat::Markdown, None)?;
        let rendered = start.elapsed().as_secs_f64();
        artifact.write(dir.join("staged/out.md"), false)?;
        let saved = start.elapsed().as_secs_f64();
        assert_eq!(page_count, result.middle_json.pages.len());
        row = json!({"cold_parse":cold_parse,"analyze":analyzed,"postprocess":parsed-analyzed,
            "parse":parsed,"render":rendered-parsed,"write":saved-rendered,"pipeline":saved});
    }
    let dst = dir.join("direct/out.md");
    let cfg = ConvertOptions {
        parse: options,
        ..Default::default()
    };
    let start = Instant::now();
    convert(&data, dst, cfg)?;
    row["convert"] = start.elapsed().as_secs_f64().into();
    Ok(row)
}

/// 以两端读取的同一冻结结果包逐种渲染，诊断和内容一并保留到各次计时结束。
fn outputs(item: &Value) -> Result<Value> {
    let result = load_bundle(item["bundle"].as_str().unwrap())?;
    let mut row = json!({});
    for index in 0..2 {
        let mut products = Vec::new();
        let mut seconds = 0.;
        for format in RenderFormat::ALL {
            let start = Instant::now();
            let artifact = result.render(format, None)?;
            let elapsed = start.elapsed().as_secs_f64();
            assert!(!artifact.content.is_empty());
            seconds += elapsed;
            row[format.as_str()] = elapsed.into();
            products.push(artifact);
        }
        row["multi_export"] = seconds.into();
        if index == 0 {
            signal()?;
        }
    }
    Ok(row)
}

/// 串行语料在同一进程内逐份读入、处理和释放。内存轮与耗时轮分离。
fn main() -> Result<()> {
    let params: Value = serde_json::from_slice(&fs::read(env::args_os().nth(1).unwrap())?)?;
    let mode = params["mode"].as_str().unwrap();
    let items = params["items"].as_array().unwrap();
    let mut measurements = vec![];
    if !matches!(mode, "render" | "single") {
        signal()?;
    }
    for item in items {
        let row = if mode == "render" {
            outputs(item)?
        } else {
            document(
                Path::new(item["destination"].as_str().unwrap()),
                item,
                mode == "single",
            )?
        };
        measurements.push(row);
    }
    println!("{}", json!(measurements));
    Ok(())
}
