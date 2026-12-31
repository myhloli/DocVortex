//! 覆盖原始素材、命名、导出用例，检查不读取宿主文件且不改动输入。
use base64::{Engine, engine::general_purpose::STANDARD};
use docvortex_common::{assets::*, files::*};
use docvortex_schema::{BlockType, ErrorKind, MiddleJson};
use serde_json::json;
use std::{fs, sync::Arc};

const RED: &[u8] = b"\xff\xd8\xffred";
const BLUE: &[u8] = b"\xff\xd8\xffblue";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\ndirect";
const TIFF: &[u8] = b"II*\0image";

/// 按 MIME 子类型生成内嵌原始字节。
fn uri(mime: &str, data: &[u8]) -> String {
    format!("data:image/{mime};base64,{}", STANDARD.encode(data))
}

/// 采用旧版命名用例中第六页的表格，源页号与页在数组中的位置不同。
fn doc(content: &str, direct: Option<&str>) -> MiddleJson {
    MiddleJson::from_dict(json!({
        "schema":"docvortex.middle","schema_version":"2.1",
        "metadata":{"file_suffix":"docx","producer":{"name":"test","version":"1"}},
        "is_full_document":false,
        "pages":[{"page_idx":5,"blocks":[{"type":"table","index":3,"content":[
            {"type":"table_body","index":3,"content":content,"image_base64":direct}
        ]}]}]
    }))
    .unwrap()
}

/// 原始图片所在主体，便于同时核对树遍历顺序。
fn body(d: &MiddleJson) -> &docvortex_schema::Block {
    let root = &d.pages[0].blocks[0];
    let nodes = iter_image_payloads(root).collect::<Vec<_>>();
    assert_eq!(nodes.len(), 1);
    nodes[0]
}

/// 保持 HTML 属性、引号和外部地址，序号包含未物化外链。
#[test]
fn markup_ordinals() {
    let u = uri("jpeg", RED);
    let original = format!(
        r#"<img src="https://example.test/a.png"><IMG alt="a > b" data-src="untouched" SRC = '{u}' width="20"><img src={u} height=3><img src="{u}">"#
    );
    let d = doc(&original, None);
    let (saved, assets) = materialize_middle(&d, &AssetStore::new(), Default::default()).unwrap();
    let mut expected = original.clone();
    for ordinal in 2..=4 {
        let path = format!("images/page_5_table_image_3_{ordinal}.jpg");
        assert_eq!(assets.require(&path).unwrap(), RED);
        expected = expected.replacen(&u, &path, 1);
    }
    assert_eq!(assets.len(), 3);
    assert_eq!(body(&d).text(), Some(original.as_str()));
    assert_eq!(body(&saved).text(), Some(expected.as_str()));
    validate_materialized_assets(&saved, &assets).unwrap();
    let (again, second) = materialize_middle(&saved, &assets, Default::default()).unwrap();
    assert_eq!(again, saved);
    assert!(second.iter().eq(assets.iter()));
    assert!(validate_materialized_assets(&saved, &AssetStore::new()).is_err());
}

/// 已有同名异内容时保留旧文件，新增名称可重复使用，内容相同只分配一份字节。
#[test]
fn conflicts_keep_ordinal() {
    let direct = "images/page_5_table_3.jpg";
    let inline = "images/page_5_table_image_3_1.jpg";
    let mut supplied = AssetStore::from_files([
        (direct, RED),
        (inline, RED),
        ("images/a.png", b"keep".as_slice()),
    ])
    .unwrap();
    let u = uri("jpeg", BLUE);
    let d = doc(&format!("<img src=\"{u}\">"), Some(&u));
    let (saved, assets) = materialize_middle(&d, &supplied, Default::default()).unwrap();
    let new = "images/page_5_table_3_duplicate_1.jpg";
    let new_inline = "images/page_5_table_image_3_1_duplicate_1.jpg";
    assert_eq!(body(&saved).image_path.as_deref(), Some(new));
    assert_eq!(
        body(&saved).text().unwrap(),
        format!("<img src=\"{new_inline}\">")
    );
    assert_eq!(assets.require(direct).unwrap(), RED);
    assert_eq!(assets.require(new).unwrap(), BLUE);
    assert!(Arc::ptr_eq(
        &assets.shared(new).unwrap().unwrap(),
        &assets.shared(new_inline).unwrap().unwrap()
    ));
    assert_eq!(supplied.len(), 3);
    assert!(supplied.add(inline, BLUE).is_err());
    let (again, second) = materialize_middle(&d, &assets, Default::default()).unwrap();
    assert_eq!(again, saved);
    assert!(second.iter().eq(assets.iter()));
}

/// 冲突的搜索次数有上界，达到上限时保持所有已登记内容不变。
#[test]
fn bounded_collisions() {
    let mut store = AssetStore::new();
    store.add("images/page_5_table_3.jpg", RED).unwrap();
    for n in 1..10_000 {
        store
            .add(&format!("images/page_5_table_3_duplicate_{n}.jpg"), RED)
            .unwrap();
    }
    let err = materialize_middle(
        &doc("", Some(&uri("jpeg", BLUE))),
        &store,
        Default::default(),
    )
    .unwrap_err();
    assert_eq!(err.message, "Too many conflicting image assets");
    assert_eq!(store.len(), 10_000);
}

/// 宿主只接收原始页号和已经解码、校验的相对路径，空回调不触发默认解析。
#[test]
fn resolvers() {
    let d = doc("<img src=\"图%20片.JPEG\">", Some("invalid"));
    let (saved, assets) = materialize_middle(
        &d,
        &AssetStore::new(),
        MaterializeOptions {
            image_resolver: Some(&mut |block, page| {
                assert_eq!((block.kind, page), (BlockType::TableBody, 5));
                Ok(Some((PNG.to_vec(), ".PNG".into())))
            }),
            asset_resolver: Some(&mut |path| {
                assert_eq!(path, "图 片.JPEG");
                Ok(RED.to_vec())
            }),
        },
    )
    .unwrap();
    assert_eq!(assets.require("images/page_5_table_3.png").unwrap(), PNG);
    assert_eq!(
        assets
            .require("images/page_5_table_image_3_1.jpeg")
            .unwrap(),
        RED
    );
    validate_materialized_assets(&saved, &assets).unwrap();
    let (copy, empty) = materialize_middle(
        &d,
        &AssetStore::new(),
        MaterializeOptions {
            image_resolver: Some(&mut |_, _| Ok(None)),
            asset_resolver: None,
        },
    )
    .unwrap();
    assert_eq!(copy, d);
    assert!(empty.is_empty());
    assert_eq!(
        materialize_middle(&d, &empty, Default::default())
            .unwrap_err()
            .message,
        "Invalid image data URI"
    );
    for path in [
        "../outside.jpg",
        "%2e%2e/outside.jpg",
        "/outside.jpg",
        "&#46;&#46;/x.jpg",
    ] {
        let bad = doc(&format!("<img src='{path}'>"), None);
        assert!(
            materialize_middle(
                &bad,
                &empty,
                MaterializeOptions {
                    asset_resolver: Some(&mut |_| panic!("路径校验之前调用了宿主")),
                    image_resolver: None
                }
            )
            .is_err()
        );
    }
}

/// 原有短后缀不改名，内联 TIFF 只允许标准 MIME。
#[test]
fn tiff_and_signatures() {
    let d = doc("<img src='scan.TIF'>", Some(&uri("tiff", TIFF)));
    let (saved, assets) = materialize_middle(
        &d,
        &AssetStore::new(),
        MaterializeOptions {
            asset_resolver: Some(&mut |_| Ok(TIFF.to_vec())),
            image_resolver: None,
        },
    )
    .unwrap();
    assert_eq!(assets.require("images/page_5_table_3.tiff").unwrap(), TIFF);
    assert_eq!(
        assets.require("images/page_5_table_image_3_1.tif").unwrap(),
        TIFF
    );
    validate_materialized_assets(&saved, &assets).unwrap();
    for ext in ["tif", ".TIFF"] {
        validate_image_payload(b"MM\0*", ext).unwrap();
        assert!(parse_image_data_uri_strict(&uri(ext, TIFF)).is_err());
    }
    for wrong in [
        uri("png", RED),
        uri("svg", b"<svg/>"),
        uri("svg+xml", b"<html/>"),
        uri("webp", b"RIFFabc"),
        uri("jpeg", b""),
        "data:image/png;base64,@@".into(),
    ] {
        assert!(parse_image_data_uri_strict(&wrong).is_err());
    }
    let dtd = "<!DOCTYPE svg [<!ENTITY a 'bad'>]><svg>&a;</svg>";
    let le = dtd
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    for bytes in [dtd.as_bytes(), &le] {
        assert!(
            validate_image_payload(bytes, "svg")
                .unwrap_err()
                .message
                .contains("DTD")
        );
    }
    assert!(extract_generated_svg_fallback(b"<svg/>").is_err());
    validate_image_payload(b"<svg/>", "svg").unwrap();
    validate_decoded_raster_size(4000, 4000).unwrap();
    for (w, h) in [(0, 1), (8193, 1), (4000, 4001)] {
        assert!(validate_decoded_raster_size(w, h).is_err());
    }
}

/// 冲突必须在任何文件安装前发现，同内容重复写入不需要允许覆盖。
#[test]
fn preflight_and_overwrite() {
    let dir = tempfile::tempdir().unwrap();
    let d = doc("", Some(&uri("jpeg", RED)));
    let root = dir.path();
    for name in [
        "images",
        "images/page_5_table_3.jpg",
        "../unsafe.json",
        "./",
        "/tmp/conflict",
    ] {
        assert!(export_middle_json(&d, root, name, true).is_err());
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
    let json = root.join("out.json");
    fs::write(&json, "old").unwrap();
    assert_eq!(
        export_middle_json(&d, root, "out.json", false)
            .unwrap_err()
            .kind,
        ErrorKind::AlreadyExists
    );
    assert!(!root.join("images").exists());
    let saved = export_middle_json(&d, root, "out.json", true).unwrap();
    assert_eq!(fs::read(&saved.image_paths[0]).unwrap(), RED);
    assert_eq!(
        MiddleJson::from_json(fs::read(&json).unwrap()).unwrap(),
        saved.middle_json
    );
    assert_eq!(
        export_middle_json(&d, root, "out.json", false)
            .unwrap()
            .json_path,
        json
    );
}

/// 输出根目录、父目录和文件本身均不允许符号链接。
#[cfg(unix)]
#[test]
fn reject_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path();
    let link = root.join("images");
    std::os::unix::fs::symlink(outside.path(), &link).unwrap();
    assert!(resolve_export_target(&link, "out.json").is_err());
    assert!(resolve_export_target(root, "images").is_err());
    assert!(resolve_export_target(root, "images/a.jpg").is_err());
    assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
}
