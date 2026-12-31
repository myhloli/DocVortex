//! 只接收上游用例的输入与外部响应，记录由 Rust 决定的调用顺序和输出，不读取原版预期值。
use anyhow::{Result, ensure};
use docvortex::{
    AnalysisResult, DocumentResult, JsonOptions, ModelJson, PostprocessOptions,
    postprocess_document,
};
use docvortex_common::assets::{self, AssetStore, MaterializeOptions};
use docvortex_schema::{self as schema, Block, MiddleJson};
use serde_json::{Value, json};
use std::{cell::RefCell, sync::Arc};

/// 以登记顺序和原始字节比较，不能按键排序掩盖顺序变化。
fn files(store: &AssetStore) -> Value {
    Value::Array(
        store
            .iter()
            .map(|(path, bytes)| json!([path, hex::encode(bytes)]))
            .collect(),
    )
}

/// 读入既有素材，输入中可能已有同名文件和可复用的相同内容。
fn store(data: &Value) -> Result<AssetStore> {
    let mut store = AssetStore::default();
    for pair in data.as_array().unwrap() {
        store.add(
            pair[0].as_str().unwrap(),
            hex::decode(pair[1].as_str().unwrap())?,
        )?;
    }
    Ok(store)
}

/// 模拟外部宿主返回图片和旁文件，只根据实际调用次数消费回调响应。
fn materialize(
    input: &Value,
    middle: &MiddleJson,
    assets: &AssetStore,
    calls: &RefCell<Vec<Value>>,
) -> schema::Result<Value> {
    let responses = &input["responses"];
    let mut image = |block: &Block, page: usize| {
        let i = calls.borrow().len();
        calls.borrow_mut().push(json!(["image", block.kind, page]));
        let value = &responses.as_array().unwrap()[i];
        Ok(if value.is_null() {
            None
        } else {
            Some((
                hex::decode(value[0].as_str().unwrap()).unwrap(),
                value[1].as_str().unwrap().to_owned(),
            ))
        })
    };
    let mut asset = |path: &str| {
        let i = calls.borrow().len();
        calls.borrow_mut().push(json!(["asset", path]));
        let value = &responses.as_array().unwrap()[i];
        Ok(hex::decode(value.as_str().unwrap()).unwrap())
    };
    let opts = MaterializeOptions {
        image_resolver: if input["image"] == true {
            Some(&mut image)
        } else {
            None
        },
        asset_resolver: if input["asset"] == true {
            Some(&mut asset)
        } else {
            None
        },
    };
    let (doc, output) = assets::materialize_middle(middle, assets, opts)?;
    Ok(
        json!({"middle":doc.to_dict(JsonOptions::FULL),"wire":doc.to_dict(JsonOptions::default()),"assets":files(&output)}),
    )
}

/// 检查公开后处理对模型、诊断和外部素材的所有权。修改返回值不能回写输入。
fn post(input: &Value, assets: &AssetStore) -> Result<schema::Result<Value>> {
    let model = ModelJson::from_dict(input["model"].clone())?;
    let mut analysis = AnalysisResult::from(model);
    analysis.diagnostics = serde_json::from_value(input["diagnostics"].clone())?;
    let original = analysis.model_json.to_dict(JsonOptions::FULL);
    let mut opts = PostprocessOptions {
        assets: None,
        keep_model_json: input["keep"] == true,
    };
    if input["analysis"] == true {
        analysis.assets = assets.clone()
    } else {
        opts.assets = Some(assets.clone())
    }
    let result = if input["analysis"] == true {
        postprocess_document(&analysis, opts)
    } else {
        postprocess_document(&analysis.model_json, opts)
    };
    let result=result.map(|mut doc| {
        for name in assets.paths() {
            assert!(Arc::ptr_eq(&assets.shared(name).unwrap().unwrap(),&doc.assets.shared(name).unwrap().unwrap()));
        }
        let value=json!({"middle":doc.middle_json.to_dict(JsonOptions::FULL),"assets":files(&doc.assets),
            "model":doc.model_json.as_ref().map(|m|m.to_dict(JsonOptions::FULL)),"diagnostics":doc.diagnostics});
        doc.middle_json.extensions.clear();
        doc.middle_json.pages.clear();
        doc.assets.add("images/new.png",b"new".to_vec()).unwrap();
        assert!(analysis.assets.get("images/new.png").unwrap().is_none());
        value
    });
    ensure!(original == analysis.model_json.to_dict(JsonOptions::FULL));
    if input["analysis"] == true {
        ensure!(files(&analysis.assets) == input["assets"])
    }
    Ok(result)
}

/// 对比独立素材目录、HTML 内嵌、失败回滚和不同宿主调用入口。
pub(super) fn run(q: &Value) -> Result<Value> {
    let input = &q["input"];
    let assets = store(&input["assets"])?;
    let calls = RefCell::new(vec![]);
    let result = match q["op"].as_str().unwrap() {
        "signature" => assets::validate_image_payload(
            &hex::decode(input["data"].as_str().unwrap())?,
            input["extension"].as_str().unwrap(),
        )
        .map(|()| Value::Null),
        "uri" => assets::parse_image_data_uri_strict(input["uri"].as_str().unwrap())
            .map(|(data, extension)| json!([hex::encode(data), extension])),
        "payloads" => {
            let block = schema::parse_block(input["block"].clone())?;
            let before = serde_json::to_value(&block)?;
            let nodes = assets::iter_image_payloads(&block).collect::<Vec<_>>();
            ensure!(before == serde_json::to_value(&block)?);
            Ok(serde_json::to_value(nodes)?)
        }
        "embed" => {
            docvortex_render::html::embed_html_images(input["html"].as_str().unwrap(), &assets)
                .map(Value::String)
        }
        "own" => post(input, &assets)?,
        op => {
            let middle = MiddleJson::from_dict(input["middle"].clone())?;
            let before = middle.to_dict(JsonOptions::FULL);
            let result = match op {
                "materialize" => materialize(input, &middle, &assets, &calls),
                "validate" => {
                    assets::validate_materialized_assets(&middle, &assets).map(|()| Value::Null)
                }
                "reject-render" => docvortex::render_artifact(
                    &middle,
                    docvortex::RenderFormat::Html,
                    Some(&assets),
                    None,
                )
                .map(|_| Value::Null),
                "reject-bundle" => {
                    let mut doc = DocumentResult::new(middle.clone());
                    doc.assets = assets.clone();
                    let dest = std::env::current_dir()?.join("analysis");
                    ensure!(!dest.exists());
                    let result = doc.save_bundle(&dest, false).map(|_| Value::Null);
                    ensure!(
                        !dest.exists()
                            && doc.middle_json == middle
                            && files(&doc.assets) == input["assets"]
                    );
                    result
                }
                _ => anyhow::bail!("未登记的素材操作 {op}"),
            };
            ensure!(before == middle.to_dict(JsonOptions::FULL));
            result
        }
    };
    ensure!(files(&assets) == input["assets"]);
    Ok(json!({"calls":calls.into_inner(), "result":result.map_err(|e|e.message)}))
}
