//! 分别以旧包和包生成前的完整分析结果为输入，要求重存包逐文件一致。
use anyhow::{Context, Result, ensure};
use docvortex::{AssetStore, DocumentResult, JsonOptions, ModelJson, load_bundle};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

/// 只对实际存在的文件计算摘要，额外和遗漏的文件均视为差异。
fn fingerprints(root: &Path) -> Result<BTreeMap<String, String>> {
    let mut result = BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            ensure!(!path.is_symlink());
            if path.is_dir() {
                pending.push(path);
                continue;
            }
            let hash = hex::encode(Sha256::digest(fs::read(&path)?));
            result.insert(
                path.strip_prefix(root)?.to_string_lossy().into_owned(),
                hash,
            );
        }
    }
    Ok(result)
}

/// 重建保存前的素材子集和未外置原始模型，语义文档必须与参照的完整视图一致。
fn original(record: &Path, old: &DocumentResult) -> Result<DocumentResult> {
    let mut data: Value = serde_json::from_slice(&fs::read(record)?)?;
    ensure!(
        old.middle_json.to_dict(JsonOptions::FULL) == data["middle"],
        "middle differs before save"
    );
    let mut assets = AssetStore::new();
    for (name, hash) in data["assets"].as_object().context("assets")? {
        let bytes = old.assets.shared(name)?.context("source asset")?;
        ensure!(hex::encode(Sha256::digest(&bytes)) == *hash);
        assets.add(name, bytes)?;
    }
    Ok(DocumentResult {
        middle_json: old.middle_json.clone(),
        assets,
        model_json: Some(ModelJson::from_dict(data["model"].take())?),
        diagnostics: serde_json::from_value(data["diagnostics"].take())?,
    })
}

/// 核对实际回读协议和所有原始文件，错误显示首个不同字节。
fn check(name: &str, root: &Path, out: &Path) -> Result<Value> {
    let bundle = root.join("bundle");
    let old = load_bundle(&bundle)?;
    let source = original(&root.join("record.json"), &old)?;
    let reference = fingerprints(&bundle)?;
    for (mode, result) in [("saved", &old), ("raw", &source)] {
        let target = out.join(name).join(mode);
        result.save_bundle(&target, true)?;
        let after = fingerprints(&target)?;
        for (file, digest) in &reference {
            if after.get(file) != Some(digest) {
                let a = fs::read(bundle.join(file))?;
                let b = fs::read(target.join(file))?;
                let i = a
                    .iter()
                    .zip(&b)
                    .position(|(x, y)| x != y)
                    .unwrap_or(a.len().min(b.len()));
                let around = |x: &[u8]| {
                    String::from_utf8_lossy(&x[i.saturating_sub(48)..x.len().min(i + 72)])
                        .into_owned()
                };
                anyhow::bail!("{mode}/{file} at {i}: {:?} / {:?}", around(&a), around(&b));
            }
        }
        ensure!(reference == after, "unexpected files");
        let restored = load_bundle(&target)?;
        ensure!(
            restored.model_json == old.model_json
                && restored.middle_json == old.middle_json
                && restored.diagnostics == old.diagnostics
        );
        ensure!(restored.assets.iter().eq(old.assets.iter()));
    }
    Ok(
        json!({"key":name,"files":reference.len(),"pages":old.middle_json.pages.len(),"original_assets":source.assets.len(),
        "archived_assets":old.assets.len(),"manifest":reference["manifest.json"]}),
    )
}

/// 发现固定基线的全部可加载文档，保存独立的验收报告。
fn main() -> Result<()> {
    let input = Path::new("output/oracle/reference");
    let out = Path::new("output/roundtrip");
    let mut keys = Vec::new();
    for entry in fs::read_dir(input)? {
        let path = entry?.path();
        if path.join("bundle/manifest.json").is_file() {
            keys.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    keys.sort();
    ensure!(keys.len() == 104);
    let mut verified = Vec::new();
    let mut files = 0;
    for key in &keys {
        let row = check(key, &input.join(key), out).with_context(|| key.to_string())?;
        files += row["files"].as_u64().unwrap();
        verified.push(row);
    }
    let summary = json!({"cases":keys.len(),"files_per_pass":files,"modes":["saved","raw"]});
    fs::write(
        out.join("report.json"),
        serde_json::to_vec_pretty(&json!({"summary":summary,"verified":verified}))?,
    )?;
    println!("{summary}");
    Ok(())
}
