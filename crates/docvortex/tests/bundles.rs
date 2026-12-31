//! 结果包 2.0 在独立目录中的读写及破损路径验收。
use docvortex::*;
use serde_json::{Value, json};
use std::{fs, path::Path};

const IMAGE: &str = "data:image/jpeg;base64,/9j/YWJj";

/// 构造含内联载荷的选页结果，默认不保留原始模型。
fn sample() -> DocumentResult {
    let mut d = DocumentResult::new(
        MiddleJson::from_dict(json!({
            "schema":"docvortex.middle","schema_version":"2.1","is_full_document":false,
            "metadata":{"file_suffix":"docx","producer":{"name":"old","version":"1"}},
            "pages":[{"page_idx":27,"blocks":[
                {"type":"image","index":1,"content":[
                    {"type":"image_body","index":1,"content":"","image_base64":IMAGE},
                    {"type":"image_caption","index":2,"content":[{"type":"text","content":"图一"}]}
                ]},
                {"type":"list","index":3,"content":[{"type":"text","index":3,"content":[{"type":"text","content":"下一段"}]}]}
            ]}]
        }))
        .unwrap(),
    );
    d.diagnostics
        .push(Diagnostic::new("diagnostic", "定位", Some(27)));
    d
}

/// 从磁盘操纵清单字段以验证不用相信外部输入。
fn edit(root: &Path, mut action: impl FnMut(&mut Value)) {
    let path = root.join("manifest.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    action(&mut manifest);
    fs::write(path, serde_json::to_vec(&manifest).unwrap()).unwrap();
}

/// 协议默认值、中文诊断、无模型、覆盖及源结果不变。
#[test]
fn no_model() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("new");
    let result = sample();
    let before = result.to_dict();
    let export = result.save_bundle(&path, false).unwrap();
    assert_eq!(export.path, path.join("manifest.json"));
    assert_eq!(
        export.asset_paths,
        [path.join("images/page_27_image_1.jpg")]
    );
    assert!(!path.join("model.json").exists());
    let saved: Value =
        serde_json::from_slice(&fs::read(path.join("middle.json")).unwrap()).unwrap();
    let parent = &saved["pages"][0]["blocks"][0];
    assert!(parent.get("continues_prev").is_none());
    let list = &saved["pages"][0]["blocks"][1];
    assert!(list.get("continues_prev").is_some_and(Value::is_null));
    assert!(list["content"][0].get("continues_prev").is_none());
    assert!(parent["content"][1].get("continues_prev").is_none());
    assert!(parent["content"][0]["image_base64"].is_null());
    let restored = load_bundle(&path).unwrap();
    assert_eq!(result.diagnostics, restored.diagnostics);
    assert!(restored.model_json.is_none());
    assert_eq!(
        restored
            .assets
            .require("images/page_27_image_1.jpg")
            .unwrap(),
        b"\xff\xd8\xffabc"
    );
    assert_eq!(result.to_dict(), before);
    assert!(result.assets.is_empty());
    assert_eq!(restored.save_bundle(&path, false).unwrap(), export);
    fs::write(&export.asset_paths[0], b"\xff\xd8\xffxyz").unwrap();
    assert!(
        load_bundle(&path)
            .unwrap_err()
            .message
            .contains("integrity mismatch")
    );
    assert_eq!(
        result.save_bundle(&path, false).unwrap_err().kind,
        ErrorKind::AlreadyExists
    );
    result.save_bundle(&path, true).unwrap();
    assert_eq!(restored.to_dict(), load_bundle(&path).unwrap().to_dict());
}

/// 只信任标准文件名和版本，不接受目录逃逸、摘要错误和缺失引用。
#[test]
fn untrusted_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let result = sample();
    for (key, bad, message) in [
        ("schema", "bad", "Unsupported"),
        ("schema_version", "1.0", "Unsupported"),
        ("middle", "../middle.json", "document paths"),
        ("model", "x.json", "document paths"),
    ] {
        result.save_bundle(root, true).unwrap();
        edit(root, |m| m[key] = json!(bad));
        assert!(load_bundle(root).unwrap_err().message.contains(message));
    }
    for path in [
        "./manifest.json",
        "model.json",
        "middle.json",
        "../foo",
        "/tmp/file",
        "x\\file",
        "https://example.invalid/a",
    ] {
        result.save_bundle(root, true).unwrap();
        edit(root, |m| m["assets"][0]["path"] = json!(path));
        assert_eq!(load_bundle(root).unwrap_err().kind, ErrorKind::InvalidData);
    }
    result.save_bundle(root, true).unwrap();
    edit(root, |m| m["assets"][0]["size"] = json!(1));
    assert!(load_bundle(root).unwrap_err().message.contains("integrity"));
    edit(root, |m| m["assets"] = json!([]));
    assert!(
        load_bundle(root)
            .unwrap_err()
            .message
            .contains("Missing materialized")
    );
}

/// 保留文件、目录冲突在安装任何旁文件之前报错。
#[test]
fn reserved_assets() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "model.json",
        "./middle.json",
        "manifest.json",
        "manifest.json/item",
        "images",
    ] {
        let mut result = sample();
        result.assets.add(name, b"x".as_slice()).unwrap();
        assert!(result.save_bundle(dir.path(), true).is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

/// 即使外部路径具有相同摘要，加载也不会跟随符号链接。
#[cfg(unix)]
#[test]
fn leaf_link() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("package");
    let out = sample().save_bundle(&root, false).unwrap();
    let outside = dir.path().join("elsewhere");
    fs::rename(&out.asset_paths[0], &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &out.asset_paths[0]).unwrap();
    assert!(load_bundle(&root).unwrap_err().message.contains("symlink"));
    assert!(sample().save_bundle(&root, true).is_err());
    assert_eq!(fs::read(outside).unwrap(), b"\xff\xd8\xffabc");
}

/// 主文件和旁文件目录重名时，必须提前拒绝，不能创建新目录或触碰既有文件。
#[test]
fn parent_file_conflicts_before_commit() {
    for main in ["document.md", "manifest.json"] {
        for existing in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().join("output");
            if existing {
                fs::create_dir(&root).unwrap();
                fs::write(root.join("keep.txt"), b"untouched").unwrap();
            }
            let child = format!("{main}/sidecar.png");
            let assets = AssetStore::from_files([(&child, b"image-payload".as_slice())]).unwrap();
            let error = if main == "document.md" {
                let artifact = RenderArtifact {
                    content: b"document".to_vec(),
                    output_format: RenderFormat::Markdown,
                    mime_type: "text/markdown",
                    assets,
                    diagnostics: Vec::new(),
                };
                artifact.write(root.join(main), false).unwrap_err()
            } else {
                let mut result = sample();
                result.assets = assets;
                result.save_bundle(&root, false).unwrap_err()
            };
            assert_eq!(
                error.message,
                format!("Export file path conflicts with a required directory: {main} -> {child}")
            );
            if existing {
                assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
                assert_eq!(fs::read(root.join("keep.txt")).unwrap(), b"untouched");
            } else {
                assert!(!root.try_exists().unwrap());
            }
        }
    }
}

/// 每个摘要只写一次，旧版显式写出仍可交换，逻辑路径恢复后复用同一份图片。
#[test]
fn compact_round_trip() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut doc = sample();
    let bytes = b"\xff\xd8\xffabc".as_slice();
    doc.assets.add("images/model.jpg", bytes)?;
    let root = dir.path().join("compact");
    let saved = doc.save_bundle(&root, false)?;
    assert_eq!(saved.asset_paths.len(), 1);
    assert_eq!(fs::read_dir(root.join("images"))?.count(), 1);
    let manifest: Value = serde_json::from_slice(&fs::read(&saved.path)?)?;
    assert_eq!(manifest["schema_version"], "2.1");
    let alias = "images/page_27_image_1.jpg";
    assert_eq!(manifest["assets"][0]["aliases"], json!([alias]));
    let mut loaded = load_bundle(&root)?;
    assert!(std::sync::Arc::ptr_eq(
        &loaded.assets.shared(alias)?.unwrap(),
        &loaded.assets.shared("images/model.jpg")?.unwrap()
    ));
    assert_eq!(loaded.save_bundle(&root, false)?, saved);
    let snapshot = loaded.prepare_export()?;
    loaded.assets.add("private.txt", b"secret".as_slice())?;
    let md = snapshot.render(RenderFormat::Markdown, None)?;
    assert_eq!(md.assets.paths().collect::<Vec<_>>(), [alias]);
    assert_eq!(md.assets.require(alias)?, bytes);
    let legacy = dir.path().join("old");
    let full = bundle::save_bundle_v2_0(&doc, &legacy, false)?;
    let old: Value = serde_json::from_slice(&fs::read(full.path)?)?;
    assert_eq!(old["schema_version"], "2.0");
    assert_eq!(full.asset_paths.len(), 2);
    assert_eq!(load_bundle(legacy)?.middle_json, loaded.middle_json);
    fs::write(&saved.asset_paths[0], b"\xff\xd8\xffxyz")?;
    assert!(load_bundle(root).unwrap_err().message.contains("integrity"));
    Ok(())
}

/// 别名不能覆盖正文、复用清单名、跳出根目录或冒充另一个真实文件。
#[test]
fn invalid_bundle_aliases() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut doc = sample();
    doc.assets
        .add("duplicate.jpg", b"\xff\xd8\xffabc".as_slice())?;
    doc.assets
        .add("different.jpg", b"\xff\xd8\xffxyz".as_slice())?;
    for bad in [
        "../outside",
        "model.json",
        "middle.json",
        "manifest.json",
        "./duplicate.jpg",
        "images/page_27_image_1.jpg",
        "different.jpg",
        "different.jpg/child",
    ] {
        doc.save_bundle(dir.path(), true)?;
        edit(dir.path(), |m| {
            let item = m["assets"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .find(|v| v.get("aliases").is_some())
                .unwrap();
            item["aliases"].as_array_mut().unwrap().push(json!(bad));
        });
        assert!(load_bundle(dir.path()).is_err(), "{bad}");
    }
    doc.save_bundle(dir.path(), true)?;
    edit(dir.path(), |m| m["schema_version"] = json!("2.0"));
    assert!(load_bundle(dir.path()).is_err());
    Ok(())
}

/// 构造含两处重复图片和一个不应从正文导出的孤立素材的表格。
fn table_document() -> DocumentResult {
    let mut doc = DocumentResult::new(MiddleJson::from_dict(json!({
        "schema":"docvortex.middle","schema_version":"2.1","is_full_document":true,
        "metadata":{"file_suffix":"docx","producer":{"name":"test","version":"1"}},
        "pages":[{"page_idx":0,"blocks":[
            {"type":"table","index":1,"content":[
                {"type":"table_body","index":1,"content":"<table><tr><td>图一<img src=\"images/a.gif\"></td><td>图二<img src=\"images/b.gif\"></td></tr></table>"}
            ]}
        ]}]
    })).unwrap());
    let (data, _) = assets::parse_image_data_uri_strict(
        "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==",
    )
    .unwrap();
    doc.assets.add("images/a.gif", data).unwrap();
    doc.assets
        .add_alias("images/b.gif", "images/a.gif")
        .unwrap();
    doc.assets
        .add("images/unused.png", b"unused".as_slice())
        .unwrap();
    doc
}

/// 重新打开带真实旁文件的 HTML 后删除源目录，表格仍然能够离线保存及回读。
#[test]
fn exported_table_reopens_without_source() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let doc = table_document();
    let src = dir.path().join("src");
    let html = doc.export(src.join("a.html"), RenderFormat::Html)?;
    assert_eq!(html.asset_paths.len(), 1);
    let text = fs::read_to_string(&html.path)?;
    assert_eq!(text.matches("images/a.gif").count(), 2);
    assert!(doc.to_dict().to_string().contains("images/b.gif"));
    let parsed = parse(
        &html.path,
        ParseOptions {
            keep_model_json: true,
            ..Default::default()
        },
    )?;
    fs::remove_dir_all(src)?;
    let bundle = dir.path().join("reopened");
    let saved = parsed.save_bundle(&bundle, false)?;
    assert_eq!(saved.asset_paths.len(), 1);
    let restored = load_bundle(bundle)?;
    assert!(restored.model_json.is_some());
    let output = restored.render(RenderFormat::Html, None)?;
    assert_eq!(output.assets.len(), 1);
    assert_eq!(
        output.assets.iter().next().unwrap().1,
        doc.assets.require("images/a.gif")?
    );
    let embedded = embed_html_images(
        std::str::from_utf8(&output.content).unwrap(),
        &output.assets,
    )?;
    assert_eq!(embedded.matches("data:image/gif;base64,").count(), 2);
    Ok(())
}

/// 目录穿越及缺失资源不能通过表格重新引入，未获准的文件保持未解析状态。
#[test]
fn table_local_image_boundary() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let html = table_document().export(dir.path().join("src/a.html"), RenderFormat::Html)?;
    let text = fs::read_to_string(&html.path)?;
    fs::copy(&html.asset_paths[0], dir.path().join("outside.gif"))?;
    for bad in ["../outside.gif", "%2e%2e/outside.gif", "missing.gif"] {
        fs::write(&html.path, text.replace("images/a.gif", bad))?;
        let parsed = parse(&html.path, ParseOptions::default())?;
        assert!(parsed.assets.is_empty(), "{bad}");
        assert!(parsed.save_bundle(dir.path().join("bad"), false).is_err());
    }
    Ok(())
}

/// 比对批量和单独渲染，验证多份正文只写一份图片，后续冲突不会留下前半批文件。
#[test]
fn batch_shared_exports_and_rollback() -> Result<()> {
    use RenderFormat::*;
    let dir = tempfile::tempdir()?;
    let doc = table_document();
    let formats = [Markdown, Html, StructuredContent, Latex];
    let out = dir.path().join("batch");
    let results = doc.export_many(&out, &formats, false)?;
    assert_eq!(results.len(), formats.len());
    for (&format, saved) in formats.iter().zip(&results) {
        let single = doc.render(format, None)?;
        assert_eq!(fs::read(&saved.path)?, single.content);
        assert_eq!(saved.asset_paths.len(), single.assets.len());
    }
    assert!(results[3].asset_paths.is_empty());
    assert_eq!(fs::read_dir(out.join("images"))?.count(), 1);
    assert_eq!(doc.export_many(&out, &formats, false)?, results);
    let other = dir.path().join("other");
    fs::create_dir(&other)?;
    fs::write(other.join("document.html"), "keep")?;
    assert!(doc.export_many(&other, &formats, false).is_err());
    assert_eq!(fs::read_dir(&other)?.count(), 1);
    assert_eq!(fs::read_to_string(other.join("document.html"))?, "keep");
    assert!(doc.export_many(&other, &[], true).is_err());
    assert!(doc.export_many(&other, &[Html, Html], true).is_err());
    Ok(())
}

/// 转码前已存在的异大小写旁文件即便未在正文使用，也不能被 TeX 转码副本占用。
#[test]
fn webp_export_preserves_reserved_names() -> Result<()> {
    let mut doc = DocumentResult::new(MiddleJson::from_dict(json!({
        "schema":"docvortex.middle","schema_version":"2.1","is_full_document":false,
        "metadata":{"file_suffix":"docx","producer":{"name":"test","version":"1"}},
        "pages":[{"page_idx":5,"blocks":[{"type":"table","index":3,"content":[
            {"type":"table_body","index":3,"content":"<table><tr><td><img src=\"images/figure.webp\"></td></tr></table>"}
        ]}]}]
    }))?);
    let (webp, _) = assets::parse_image_data_uri_strict(
        "data:image/webp;base64,UklGRjAAAABXRUJQVlA4ICQAAABQAQCdASoJAAcAAUAmJQBOgCgAAP76id+R2EN2HLri5shvAAA=",
    )?;
    doc.assets.add("images/figure.webp", webp.clone())?;
    doc.assets
        .add("images/figure.JPG", b"occupied".as_slice())?;
    let snapshot = doc.prepare_export()?;
    let single = doc.render(RenderFormat::Latex, None)?;
    let name = "images/figure_duplicate_1.jpg";
    assert!(String::from_utf8_lossy(&single.content).contains(name));
    let jpeg = single.assets.require(name)?;
    assert!(jpeg.starts_with(b"\xff\xd8\xff"));
    let batch = snapshot.render(RenderFormat::Latex, None)?;
    assert_eq!(single.content, batch.content);
    assert_eq!(batch.assets.require(name)?, jpeg);
    assert_eq!(batch.assets.len(), 1);
    let again = snapshot.render(RenderFormat::Latex, None)?;
    assert!(std::sync::Arc::ptr_eq(
        &batch.assets.shared(name)?.unwrap(),
        &again.assets.shared(name)?.unwrap()
    ));
    let html = snapshot.render(RenderFormat::Html, None)?;
    assert_eq!(html.assets.require("images/figure.webp")?, webp);
    assert_eq!(doc.assets.require("images/figure.JPG")?, b"occupied");
    assert_eq!(doc.assets.len(), 2);
    Ok(())
}
