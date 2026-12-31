//! 读写 Bundle 2.0 和按内容保存图片别名的 Bundle 2.1。
use crate::{
    AssetStore, Diagnostic, DocumentResult, ExportResult, JsonOptions, MiddleJson, ModelJson,
    Result,
    assets::{materialize_middle, parse_image_data_uri_strict, validate_materialized_assets},
    files::{commit_export_files, resolve_export_target, validate_export_path_relationships},
    schema::{invalid, json_bytes, validate_image_sidecar_path},
};
use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, fs, path::Path, sync::LazyLock};

const RESERVED: [&str; 3] = ["manifest.json", "middle.json", "model.json"];
#[derive(Serialize, Deserialize)]
struct AssetEntry {
    path: String,
    size: usize,
    sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    aliases: Vec<String>,
}

#[derive(Serialize, Deserialize)]
struct Manifest {
    schema: String,
    schema_version: String,
    middle: String,
    #[serde(default)]
    diagnostics: Vec<Diagnostic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model: Option<String>,
    assets: Vec<AssetEntry>,
}

/// 模型中的内嵌图片使用内容寻址，保留与语义素材路径之间的别名。
fn add_model_image(uri: &str, assets: &mut AssetStore) -> Result<String> {
    let (data, ext) = parse_image_data_uri_strict(uri)?;
    assets.add_model_image(data, &ext)
}

/// 递归外置 RawBlock、富文本和自定义扩展中的图片，保持其它键顺序。
fn externalize_model(v: &mut Value, assets: &mut AssetStore) -> Result<()> {
    static INLINE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"data:image/[^;"']+;base64,[^"']+"#).unwrap());
    match v {
        Value::Array(items) => {
            for item in items {
                externalize_model(item, assets)?;
            }
        }
        Value::Object(map) => {
            for field in map.values_mut() {
                externalize_model(field, assets)?;
            }
            if let Some(uri) = map.get("image_base64").and_then(Value::as_str) {
                let path = add_model_image(uri, assets)?;
                map.insert("image_path".into(), Value::String(path));
                map.shift_remove("image_base64");
            }
        }
        Value::String(s) if s.contains("data:image/") && !s.starts_with("data:image/") => {
            let mut result = String::new();
            let mut previous = 0;
            for m in INLINE.find_iter(s) {
                result.push_str(&s[previous..m.start()]);
                result.push_str(&add_model_image(m.as_str(), assets)?);
                previous = m.end();
            }
            if previous != 0 {
                result.push_str(&s[previous..]);
                *s = result;
            }
        }
        _ => {}
    }
    Ok(())
}

/// 只移除子块中由完整序列化补入的空续段标记，保留顶层续段和自定义字段。
fn clean_children(block: &mut Value) {
    if let Some(children) = block.get_mut("content").and_then(Value::as_array_mut) {
        for child in children {
            if let Some(map) = child.as_object_mut()
                && map.get("continues_prev").is_some_and(Value::is_null)
            {
                map.shift_remove("continues_prev");
            }
            clean_children(child);
        }
    }
}

/// 完整语义文档可回读视图，与普通序列化的空值约束分开。
pub fn serializable_middle(middle: &MiddleJson) -> Value {
    let mut value = middle.to_dict(JsonOptions::FULL);
    for page in value["pages"].as_array_mut().expect("pages") {
        for block in page["blocks"].as_array_mut().expect("blocks") {
            clean_children(block);
        }
    }
    value
}

/// 预检语义引用和清单，再将两份协议、素材和清单按序写入同一事务。
pub fn save_bundle(
    result: &DocumentResult,
    path: impl AsRef<Path>,
    overwrite: bool,
) -> Result<ExportResult> {
    save(result, path.as_ref(), overwrite, true)
}

/// 供仍需由旧版消费者打开的场景使用，按 2.0 为每个逻辑路径写出独立文件。
pub fn save_bundle_v2_0(
    result: &DocumentResult,
    path: impl AsRef<Path>,
    overwrite: bool,
) -> Result<ExportResult> {
    save(result, path.as_ref(), overwrite, false)
}

/// 共用模型和语义协议的序列化流程，只在写清单时区分物理文件和逻辑路径。
fn save(
    result: &DocumentResult,
    path: &Path,
    overwrite: bool,
    compact: bool,
) -> Result<ExportResult> {
    let root = std::path::absolute(path)?;
    let (middle, mut assets) =
        materialize_middle(&result.middle_json, &result.assets, Default::default())?;
    middle.validate()?;
    validate_materialized_assets(&middle, &assets)?;
    let middle_json = json_bytes(&serializable_middle(&middle), None)?;
    let mut files = IndexMap::from([("middle.json".to_owned(), middle_json.as_slice())]);
    let model_json;
    if let Some(model) = &result.model_json {
        model.validate()?;
        let mut value = model.to_dict(JsonOptions::FULL);
        externalize_model(&mut value, &mut assets)?;
        model_json = json_bytes(&value, Some(2))?;
        files.insert("model.json".to_owned(), &model_json);
    }
    let mut entries: Vec<AssetEntry> = Vec::with_capacity(assets.len());
    let mut seen = HashMap::<[u8; 32], usize>::new();
    let mut physical = Vec::new();
    for (name, data, digest) in assets.entries() {
        if RESERVED.contains(&name) {
            return Err(invalid(
                "Bundle assets conflict with reserved document files",
            ));
        }
        if compact && let Some(&index) = seen.get(digest) {
            entries[index].aliases.push(name.to_owned());
            continue;
        }
        seen.insert(*digest, entries.len());
        entries.push(AssetEntry {
            path: name.into(),
            size: data.len(),
            sha256: hex::encode(digest),
            aliases: Vec::new(),
        });
        files.insert(name.to_owned(), data);
        physical.push(root.join(name));
    }
    let has_aliases = entries.len() < assets.len();
    if has_aliases {
        validate_export_path_relationships(RESERVED.into_iter().chain(assets.paths()))?;
        for entry in &mut entries {
            entry.aliases.sort_unstable();
        }
    }
    entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    let manifest = Manifest {
        schema: "docvortex.bundle".into(),
        schema_version: if has_aliases { "2.1" } else { "2.0" }.into(),
        middle: "middle.json".into(),
        diagnostics: result.diagnostics.clone(),
        model: result.model_json.as_ref().map(|_| "model.json".into()),
        assets: entries,
    };
    let manifest_json = json_bytes(&manifest, Some(2))?;
    files.insert("manifest.json".to_owned(), &manifest_json);
    commit_export_files(&root, &files, overwrite)?;
    Ok(ExportResult {
        path: root.join("manifest.json"),
        asset_paths: physical,
    })
}

/// 仅读取清单显式列出的包内常规文件，验证长度、摘要和已物化引用。
pub fn load_bundle(path: impl AsRef<Path>) -> Result<DocumentResult> {
    let root = std::path::absolute(path)?;
    let read = |name: &str| -> Result<Vec<u8>> {
        let path = resolve_export_target(&root, name)?;
        if !fs::metadata(&path)?.is_file() {
            return Err(invalid(format!(
                "Bundle entry must be a regular file: {name}"
            )));
        }
        Ok(fs::read(path)?)
    };
    let value: Value = serde_json::from_slice(&read("manifest.json")?)?;
    if value["schema"] != "docvortex.bundle"
        || !matches!(value["schema_version"].as_str(), Some("2.0" | "2.1"))
    {
        return Err(invalid("Unsupported DocVortex bundle schema"));
    }
    if value["middle"] != "middle.json"
        || !(value["model"].is_null() || value["model"] == "model.json")
    {
        return Err(invalid("Invalid bundle document paths"));
    }
    let manifest: Manifest = serde_json::from_value(value)?;
    let mut assets = AssetStore::new();
    for item in manifest.assets {
        let name = validate_image_sidecar_path(&item.path)?;
        if RESERVED.contains(&name.as_str()) {
            return Err(invalid("Bundle asset uses a reserved document path"));
        }
        if assets.get(&name)?.is_some() {
            return Err(invalid(format!("Duplicate asset path: {name}")));
        }
        if manifest.schema_version == "2.0" && !item.aliases.is_empty() {
            return Err(invalid("Bundle 2.0 does not support asset aliases"));
        }
        let data = read(&name)?;
        let size = data.len();
        assets.add(&name, data)?;
        if size != item.size
            || assets.digest(&name)?.map(hex::encode).as_ref() != Some(&item.sha256)
        {
            return Err(invalid(format!(
                "Bundle asset integrity mismatch: {}",
                item.path
            )));
        }
        for alias in item.aliases {
            let alias = validate_image_sidecar_path(&alias)?;
            if RESERVED.contains(&alias.as_str()) {
                return Err(invalid("Bundle asset uses a reserved document path"));
            }
            assets.add_alias(&alias, &name)?;
        }
    }
    if manifest.schema_version == "2.1" {
        validate_export_path_relationships(RESERVED.into_iter().chain(assets.paths()))?;
    }
    let middle_json = MiddleJson::from_json(read(&manifest.middle)?)?;
    validate_materialized_assets(&middle_json, &assets)?;
    let model_json = manifest
        .model
        .map(|name| ModelJson::from_json(read(&name)?))
        .transpose()?;
    Ok(DocumentResult {
        middle_json,
        assets,
        model_json,
        diagnostics: manifest.diagnostics,
    })
}
