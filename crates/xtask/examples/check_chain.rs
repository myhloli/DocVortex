//! 从真实 Rust 分析结果重新加载 Bundle 后调用所有导出器。参考结果不参与转换。
use anyhow::{Context, Result, ensure};
use clap::Parser;
use docvortex::{self as dv, DocumentResult, ParseOptions, RenderFormat};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Parser)]
struct Command {
    #[arg(long)]
    root: PathBuf,
    #[arg(long)]
    corpus: Option<String>,
    #[arg(long, value_delimiter = ',')]
    formats: Vec<String>,
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
}
/// 读取验收目录中的一份清单。
fn read(path: impl AsRef<Path>) -> Result<Value> {
    let p = path.as_ref();
    Ok(serde_json::from_slice(
        &fs::read(p).with_context(|| p.display().to_string())?,
    )?)
}
/// 所有内容哈希在真正写入之后重新测量。
fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
/// 保持与 SDK 默认目标一致，每种格式独立目录，避免同名素材互相覆盖。
fn render(doc: &DocumentResult, folder: &Path, format: RenderFormat) -> Result<Value> {
    let ext = match format {
        RenderFormat::Markdown => "md",
        RenderFormat::StructuredContent => "json",
        RenderFormat::Latex => "tex",
        _ => format.as_str(),
    };
    let target = folder.join(format.as_str());
    fs::create_dir_all(&target)?;
    let path = target.join(format!("out.{ext}"));
    let artifact = match doc.render(format, None) {
        Ok(v) => v,
        Err(e) => return Ok(json!({"error":e,"exception":e.format.map(|v|format!("{v:?}"))})),
    };
    artifact.write(&path, true)?;
    let raw = fs::read(&path)?;
    ensure!(
        artifact.content == raw
            && artifact.output_format == format
            && artifact.mime_type == format.mime_type()
    );
    let mut assets = BTreeMap::new();
    for (name, data) in artifact.assets.iter() {
        let disk = fs::read(target.join(name))?;
        ensure!(disk == data);
        assets.insert(name, hash(&disk));
    }
    Ok(
        json!({"sha256":hash(&raw),"size":raw.len(),"assets":assets,"diagnostics":artifact.diagnostics,"mime":artifact.mime_type}),
    )
}
/// 使用解析阶段生成的离线包。保持原始生产者版本，检查每次渲染前后协议一致。
fn outputs(bundle: &Path, folder: &Path, cmd: &Command) -> Result<()> {
    let doc = dv::load_bundle(bundle)?;
    let before = doc.middle_json.clone();
    let mut report = json!({});
    for f in RenderFormat::ALL {
        if cmd.formats.is_empty() || cmd.formats.iter().any(|name| name == f.as_str()) {
            report[f.as_str()] = render(&doc, folder, f)?;
            ensure!(doc.middle_json == before)
        }
    }
    ensure!(report.as_object().is_some_and(|m| m.len()
        == if cmd.formats.is_empty() {
            7
        } else {
            cmd.formats.len()
        }));
    fs::write(
        folder.join("renders.json"),
        serde_json::to_vec_pretty(&report)?,
    )?;
    Ok(())
}
/// 大型独立语料逐件从 SHA 标识的原始输入解析，不以旧中间协议代替新分析。
fn prepare(group: &str, cmd: &Command) -> Result<Vec<String>> {
    let base = Path::new("output/native").join(group);
    let index = read(base.join("index.json"))?;
    let report = read(base.join("report-all.json"))?;
    ensure!(report["failures"] == json!([]) && report["count"] == index.as_array().unwrap().len());
    let mut keys = vec![];
    for row in index.as_array().unwrap() {
        let name = row["tests"][0].as_str().unwrap();
        let Some(key) = name.strip_suffix("/analyze") else {
            continue;
        };
        if !cmd.only.is_empty() && !cmd.only.iter().any(|s| s == key) {
            continue;
        }
        ensure!(
            key.bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
                && key != ".."
                && key != "."
        );
        let id = row["key"].as_str().unwrap();
        let record = fs::read(base.join(id))?;
        ensure!(hash(&record) == id);
        let request: Value = serde_json::from_slice(&record)?;
        // 错误样本已由 check_native 比对完整错误对象。仅合法的分析结果进入 Bundle 回读。
        if matches!(row["status"].as_str(), Some("error" | "post_error")) {
            ensure!(
                request.get("error").is_some() || request["result"].get("post_error").is_some()
            );
            continue;
        }
        let input = request["request"]["input"].as_str().unwrap();
        let data = fs::read(base.parent().unwrap().join("inputs").join(input))?;
        ensure!(hash(&data) == input);
        let options = ParseOptions {
            file_suffix: request["request"]["params"]["file_suffix"]
                .as_str()
                .map(String::from),
            keep_model_json: true,
            ..Default::default()
        };
        let doc = dv::parse(data.as_slice(), options)?;
        let dir = cmd.root.join("parse").join(key);
        fs::create_dir_all(&dir)?;
        doc.save_bundle(dir.join("bundle"), true)?;
        keys.push(key.to_owned());
    }
    Ok(keys)
}
/// 检查通过的输入才进入成品验收，编号在各阶段复用。
fn main() -> Result<()> {
    let cmd = Command::parse();
    let keys: Vec<String> = if let Some(group) = &cmd.corpus {
        prepare(group, &cmd)?
    } else {
        let compare = read(cmd.root.join("compare.json"))?;
        ensure!(compare["matched"] == compare["total"] && compare["total"] != 0);
        serde_json::from_value(read(cmd.root.join("parse/summary.json"))?["cases"].take())?
    };
    // 仅轮换本工具的语料成品目录。旧哈希图片不能与新素材混放，旧报告留在历史目录。
    let products = cmd.root.join("products");
    if cmd.corpus.is_some()
        && cmd.only.is_empty()
        && cmd.formats.is_empty()
        && products.join("index.json").is_file()
    {
        let run = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_nanos();
        let history = cmd.root.join("history");
        fs::create_dir_all(&history)?;
        fs::rename(&products, history.join(format!("products-{run}")))?;
    }
    let mut done = vec![];
    for key in keys {
        if !cmd.only.is_empty() && !cmd.only.contains(&key) {
            continue;
        }
        let bundle = cmd.root.join("parse").join(&key).join("bundle");
        if !bundle.exists() {
            let record = read(bundle.parent().unwrap().join("record.json"))?;
            ensure!(record.get("error").is_some(), "missing bundle {key}");
            continue;
        }
        let dir = cmd.root.join("products").join(&key);
        outputs(&bundle, &dir, &cmd).with_context(|| key.clone())?;
        done.push(key);
        if done.len() % 20 == 0 {
            println!("{} documents", done.len())
        }
    }
    ensure!(!done.is_empty() && (cmd.only.is_empty() || done.len() == cmd.only.len()));
    fs::write(
        cmd.root.join("products/index.json"),
        serde_json::to_vec_pretty(&done)?,
    )?;
    println!("{} documents from Rust bundles", done.len());
    Ok(())
}
