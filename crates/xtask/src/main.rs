//! 独立于产品的迁移验收工具。只读两个运行目录，不改写参照或候选。
#[path = "../examples/shared/media.rs"]
mod media;
use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Parser)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// 核对冻结源码、输入和参照运行的完整性。
    Verify {
        #[arg(default_value = "output/oracle")]
        root: PathBuf,
    },
    /// 对照记录，默认核对全部输入、结果字段和素材摘要。
    Compare {
        reference: PathBuf,
        candidate: PathBuf,
        #[arg(long)]
        case: Vec<String>,
        /// 指定新生产者版本，仅允许对应的生产者字段变化。
        #[arg(long)]
        rust_version: Option<String>,
        #[arg(long)]
        report: Option<PathBuf>,
        /// 指定已逐对回读的图片清单，不指定时严格比较字节。
        #[arg(long)]
        media_pairs: Option<String>,
    },
}

/// 加载 JSON 时报告真实文件位置。
fn read(path: &Path) -> Result<Value> {
    serde_json::from_slice(&fs::read(path).with_context(|| path.display().to_string())?)
        .with_context(|| path.display().to_string())
}

/// 核实字节摘要，防止复用过期证据。
fn check_digest(path: &Path, expected: &Value) -> Result<()> {
    let actual = hex::encode(Sha256::digest(
        fs::read(path).with_context(|| path.display().to_string())?,
    ));
    ensure!(expected == &actual, "内容摘要不匹配 {}", path.display());
    Ok(())
}

/// 基线目录必须包含每一份源文件、输入、结果和完整七种输出。
fn verify(root: &Path) -> Result<()> {
    let meta = read(&root.join("baseline.json"))?;
    ensure!(
        meta["commit"] == "f92089f75d120f42763d81d5b61a071288025e72" && meta["protocol"] == 55,
        "参照身份错误"
    );
    let source = root.join("source-files.json");
    check_digest(&source, &meta["source"])?;
    let sources = read(&source)?;
    for (p, v) in sources.as_object().context("缺少源文件")? {
        check_digest(&root.join("source").join(p), v)?;
    }
    let path = root.join("inputs.json");
    check_digest(&path, &meta["inputs"])?;
    let inputs = read(&path)?;
    let summary = read(&root.join("reference/summary.json"))?;
    let cases = inputs.as_object().context("缺少用例")?;
    ensure!(
        !cases.is_empty()
            && cases.len() as u64 == meta["cases"].as_u64().unwrap_or_default()
            && summary.as_object().map(|m| m.len()) == Some(cases.len()),
        "用例数不一致"
    );
    let mut matrix = 0;
    for (key, c) in cases {
        check_digest(
            &root
                .join("inputs")
                .join(c["path"].as_str().context("缺少输入路径")?),
            &c["sha256"],
        )?;
        let folder = root.join("reference").join(key);
        let record = &summary[key];
        let status = record["status"].as_str().context("缺少状态")?;
        ensure!(
            status == "ok" || status.starts_with("error:"),
            "参照运行未成功 {key}"
        );
        let files = record["sha256"].as_object().context("缺少文件摘要")?;
        ensure!(files.contains_key("record.json"), "缺少结果 {key}");
        for (file, sha) in files {
            check_digest(&folder.join(file), sha)?;
        }
        if c["group"] == "matrix" {
            ensure!(status == "ok", "基础格式参照失败 {key}");
            for ext in ["md", "html", "json", "tex", "epub", "docx", "pdf"] {
                ensure!(
                    files.contains_key(&format!("out.{ext}")),
                    "缺少输出 {key} {ext}"
                );
                matrix += 1;
            }
        }
    }
    ensure!(matrix == 147, "格式矩阵缺失 {matrix}");
    println!(
        "已核验 {} 份源码、{} 个调用、{} 个导出",
        sources.as_object().unwrap().len(),
        cases.len(),
        matrix
    );
    Ok(())
}

#[derive(Default)]
struct Diff {
    count: usize,
    examples: Vec<Value>,
}

impl Diff {
    /// 差异总量完整保留，避免将巨型图片和文档直接写入报告。
    fn push(&mut self, path: &str, kind: &str, left: &Value, right: &Value) {
        self.count += 1;
        if self.examples.len() < 30 {
            self.examples.push(
                json!({"path":path,"kind":kind,"before":preview(left),"after":preview(right)}),
            );
        }
    }

    /// 按字段递归比对，显式区分缺字段、空值、类型变化和列表截断。
    fn compare(&mut self, path: &str, left: &Value, right: &Value) {
        match (left, right) {
            (Value::Object(a), Value::Object(b)) => {
                for (k, v) in a {
                    let p = format!("{path}/{}", pointer_key(k));
                    if let Some(w) = b.get(k) {
                        self.compare(&p, v, w);
                    } else {
                        self.push(&p, "missing", v, &Value::Null);
                    }
                }
                for (k, v) in b {
                    if !a.contains_key(k) {
                        self.push(
                            &format!("{path}/{}", pointer_key(k)),
                            "added",
                            &Value::Null,
                            v,
                        );
                    }
                }
            }
            (Value::Array(a), Value::Array(b)) => {
                if a.len() != b.len() {
                    self.push(path, "length", &json!(a.len()), &json!(b.len()));
                }
                for (i, (v, w)) in a.iter().zip(b).enumerate() {
                    self.compare(&format!("{path}/{i}"), v, w);
                }
            }
            _ if left != right => self.push(path, "value", left, right),
            _ => {}
        }
    }
}

/// 用 JSON Pointer 转义字段名中的路径符号。
fn pointer_key(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// 仅截断报告预览，判定仍基于完整数据。
fn preview(v: &Value) -> String {
    match v {
        Value::String(s) => s.chars().take(160).collect(),
        Value::Object(m) => format!("object({})", m.len()),
        Value::Array(a) => format!("array({})", a.len()),
        _ => v.to_string(),
    }
}

/// 仅归一化已确认是本次新建的三个生产者版本，外部应用扩展原样核对。
fn compare_record(mut left: Value, right: Value, rust_version: Option<&str>) -> Result<Diff> {
    if let Some(ver) = rust_version {
        ensure!(!ver.is_empty(), "生产者版本为空");
        for key in [
            "/metadata/producer",
            "/model/metadata/producer",
            "/middle/metadata/producer",
        ] {
            if let Some(p) = left.pointer_mut(key) {
                ensure!(
                    p["name"] == "docvortex" && p["version"] == "0.11.2",
                    "参照生产者异常"
                );
                p["version"] = Value::String(ver.to_owned());
            }
        }
    }
    let mut diff = Diff::default();
    diff.compare("", &left, &right);
    Ok(diff)
}

/// 整批校验使用参照清单确定范围，候选缺失直接失败。
fn compare(
    reference: &Path,
    candidate: &Path,
    selected: Vec<String>,
    version: Option<&str>,
    report: Option<PathBuf>,
    media_pairs: Option<&str>,
) -> Result<()> {
    let media = if let Some(path) = media_pairs {
        ensure!(Path::new(path).is_file(), "无可用图片回读清单");
        media::Media::load(path)?
    } else {
        media::Media::default()
    };
    let manifest = read(&reference.join("summary.json"))?;
    let all = manifest.as_object().context("参照清单无效")?;
    let cases = if selected.is_empty() {
        all.keys().cloned().collect()
    } else {
        selected
    };
    ensure!(!cases.is_empty(), "未选择任何用例");
    let mut records = Vec::new();
    let mut errors = 0;
    for key in &cases {
        let entry = all.get(key).with_context(|| format!("未知用例 {key}"))?;
        let path = reference.join(key).join("record.json");
        check_digest(&path, &entry["sha256"]["record.json"])?;
        let actual = candidate.join(key).join("record.json");
        let mut expected = read(&path)?;
        let candidate = read(&actual)?;
        let aligned = media.align(&mut expected, &candidate, false);
        let d = compare_record(expected, candidate, version)?;
        if aligned > 0 {
            println!("{key} {aligned} 处图片编码已逐对回读");
        }
        if d.count > 0 {
            errors += 1;
            println!("{key} {} 处差异，首处 {}", d.count, d.examples[0]);
        }
        records.push(json!({"case":key,"media_readback":aligned,"differences":d.count,"examples":d.examples}));
    }
    let matched = cases.len() - errors;
    if let Some(p) = report {
        let mut file = fs::File::create_new(p)?;
        serde_json::to_writer_pretty(
            &mut file,
            &json!({"total":cases.len(),"matched":matched,"records":records}),
        )?;
    }
    println!("一致 {matched}/{}", cases.len());
    ensure!(errors == 0, "{} 个用例不符", errors);
    Ok(())
}

/// 执行显式选择的离线校验。
fn main() -> Result<()> {
    match Args::parse().command {
        Command::Verify { root } => verify(&root),
        Command::Compare {
            reference,
            candidate,
            case,
            rust_version,
            media_pairs,
            report,
        } => compare(
            &reference,
            &candidate,
            case,
            rust_version.as_deref(),
            report,
            media_pairs.as_deref(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证工具能同时发现正文、结构、素材、诊断、未知扩展以及空值缺失。
    #[test]
    fn detects_regressions() -> Result<()> {
        let a = json!({"middle":{"pages":[{"text":"原文","index":1}],"extensions":{"a/b":null}},"assets":{"images/a.png":"abc"},"diagnostics":[]});
        let mut b = a.clone();
        b["middle"]["pages"][0]["text"] = json!("漏字");
        b["middle"]["pages"][0]["index"] = json!(0);
        b["middle"]["extensions"] = json!({});
        b["assets"]["images/a.png"] = json!("bad");
        b["diagnostics"] = json!([{"code":"broken_page"}]);
        let d = compare_record(a, b, None)?;
        assert_eq!(d.count, 5);
        assert!(
            d.examples
                .iter()
                .any(|v| v["path"] == "/middle/extensions/a~1b")
        );
        Ok(())
    }

    /// 生产者许可差异只作用于明确的路径和明确的目标版本。
    #[test]
    fn version_guard() -> Result<()> {
        let a = json!({"metadata":{"producer":{"name":"docvortex","version":"0.11.2"}},"extensions":{"version":"keep"}});
        let mut b = a.clone();
        b["metadata"]["producer"]["version"] = json!("0.1.0");
        assert_eq!(
            compare_record(a.clone(), b.clone(), Some("0.1.0"))?.count,
            0
        );
        assert_eq!(
            compare_record(a.clone(), b.clone(), Some("1.0.0"))?.count,
            1
        );
        b["extensions"]["version"] = json!("0.1.0");
        assert_eq!(compare_record(a, b, Some("0.1.0"))?.count, 1);
        Ok(())
    }
}
