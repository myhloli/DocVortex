//! 独立检查 DOCX 书签、合并单元格、媒体回滚和原始定位。
use super::*;
use serde_json::{Value, json};
use std::io::{Cursor, Read};

/// 用与外部 SDK 相同的校验构造单页测试文档。
fn doc(blocks: Value) -> MiddleJson {
    MiddleJson::from_dict(json!({
        "schema":"docvortex.middle","schema_version":"2.1","is_full_document":true,
        "metadata":{"file_suffix":"docx","producer":{"name":"docvortex","version":"test"}},
        "pages":[{"page_idx":4,"blocks":blocks}]
    }))
    .unwrap()
}
/// 重新打开单一部件并通过独立 XML 解析器校验。
fn part(data: &[u8], name: &str) -> String {
    let mut z = zip::ZipArchive::new(Cursor::new(data)).unwrap();
    let mut s = String::new();
    z.by_name(name).unwrap().read_to_string(&mut s).unwrap();
    roxmltree::Document::parse(&s).unwrap();
    s
}
/// 链接可前向引用安全化的书签，混合表头和纵向合并格都有实际 Word 结构。
#[test]
fn native_elements() {
    let doc = doc(json!([
        {"type":"text","index":0,"content":[{"type":"hyperlink","url":"#sec-a","content":[{"type":"text","content":"link"}]}]},
        {"type":"paragraph_title","index":1,"level":2,"anchor":"sec-a","content":[{"type":"text","content":"A & B"}]},
        {"type":"table","index":2,"content":[{"type":"table_body","index":2,"content":"<table><thead><tr><th colspan='2'>标题</th></tr></thead><tr><td rowspan='2'>A</td><td>B</td></tr><tr><td><a href='https://example.org'>C</a></td></tr></table>"}]},
        {"type":"equation","index":3,"content":"\\left(\\int x\\right)\\tag{12}"}
    ]));
    let copy = doc.clone();
    let data = render_docx(&doc, &Default::default()).unwrap();
    assert_eq!(doc, copy);
    let text = part(&data, "word/document.xml");
    for expected in [
        r#"w:anchor="sec_a""#,
        r#"w:name="sec_a""#,
        "A &amp; B",
        "w:tblHeader",
        "w:gridSpan",
        "w:vMerge/",
        "<m:dPr>",
        "∫",
        "(12)",
    ] {
        assert!(text.contains(expected), "{expected}")
    }
    assert!(!text.contains("<m:sub/>"));
    assert!(part(&data, "word/_rels/document.xml.rels").contains("https://example.org"))
}
/// 表格构造失败时不遗留外链，错误包含顶层块和输入页面位置。
#[test]
fn rollback_and_location() {
    let doc = doc(json!([
        {"type":"table","index":8,"content":[{"type":"table_body","index":8,"content":"<table><tr><td><a href='https://example.org'>A</a><img src='images/missing.png'></td></tr></table>"}]}
    ]));
    let err = render_docx(&doc, &Default::default())
        .unwrap_err()
        .docx
        .unwrap();
    assert_eq!(
        (err.page_idx, err.block_index, err.block_type),
        (4, Some(8), Table)
    );
    let mut r = Renderer {
        bookmarks: Bookmarks::default(),
        package: Package::default(),
        sources: Default::default(),
    };
    assert!(
        r.tables(doc.pages[0].blocks[0].body().unwrap().text().unwrap())
            .is_err()
    );
    let data = r.package.finish(String::new()).unwrap();
    assert!(!part(&data, "word/_rels/document.xml.rels").contains("example.org"));
}

/// 有效 JPEG 以 APP2 色彩配置开头时，回读 Word 媒体必须逐字节保留原图和色彩配置。
#[test]
fn jpeg_with_leading_icc_profile() {
    use base64::Engine;
    let mut bytes = docvortex_common::image_encoding::jpeg_rgb(&[12, 42, 90], 1, 1, 75).unwrap();
    bytes.splice(
        2..2,
        b"\xff\xe2\x00\x10ICC_PROFILE\0\x01\x01".iter().copied(),
    );
    assert!(image::load_from_memory(&bytes).is_ok());
    let uri = format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    );
    let doc = doc(
        json!([{"type":"image","index":1,"content":[{"type":"image_body","index":1,"image_base64":uri,"content":""}]}]),
    );
    let data = render_docx(&doc, &Default::default()).unwrap();
    let mut zip = zip::ZipArchive::new(Cursor::new(&data)).unwrap();
    let mut media = Vec::new();
    zip.by_name("word/media/image1.jpg")
        .unwrap()
        .read_to_end(&mut media)
        .unwrap();
    assert_eq!(media, bytes);
    assert!(part(&data, "word/_rels/document.xml.rels").contains("media/image1.jpg"));
}

/// 回放原测试在图片入口传入的载荷与宿主响应。逐个比对错误、回调、尺寸、原始字节或转码像素。
#[test]
fn image_contracts() {
    use crate::{AssetResolver, RenderFormat::Docx, raster};
    use base64::{Engine, engine::general_purpose::STANDARD};
    use std::cell::Cell;

    let fixtures: Vec<Value> =
        serde_json::from_str(include_str!("../../tests/fixtures/docx-images.json")).unwrap();
    let decode = |v: &Value| STANDARD.decode(v.as_str().unwrap()).unwrap();
    assert_eq!(
        fixtures
            .iter()
            .map(|v| v["suite"].as_str().unwrap())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        27
    );
    for case in fixtures {
        let label = case["suite"].as_str().unwrap();
        let calls = case["calls"].as_array().unwrap();
        let at = Cell::new(0);
        let request = |name: &str| {
            let i = at.get();
            at.set(i + 1);
            let rec = &calls[i];
            assert_eq!(name, rec["path"], "{label}");
            if rec["data"].is_null() {
                Err(docvortex_schema::invalid("disk unavailable"))
            } else {
                Ok(decode(&rec["data"]))
            }
        };
        let resolver = (case["resolver"] == true).then_some(&request as &AssetResolver<'_>);
        let sources = raster::Sources {
            resolver,
            cache: None,
        };
        let result = match case["op"].as_str().unwrap() {
            "bytes" => {
                raster::prepare(decode(&case["data"]), case["declared"].as_str(), Docx, None)
            }
            "html" => raster::html(case["source"].as_str().unwrap(), sources, Docx),
            "block" => {
                let block = docvortex_schema::parse_block(case["block"].clone()).unwrap();
                raster::block(&block, sources, Docx)
            }
            _ => panic!("{label}"),
        };
        assert_eq!(at.get(), calls.len(), "{label}");
        if let Some(message) = case["error"].as_str() {
            assert_eq!(result.err().as_deref(), Some(message), "{label}");
            continue;
        }
        let image = result.unwrap();
        assert_eq!(json!([image.width, image.height]), case["size"], "{label}");
        assert_eq!(
            image.svg,
            case.get("svg").filter(|x| !x.is_null()).map(decode),
            "{label}"
        );
        // 保留 v0.11.2 的输入母本，仅这一条普通有损 WebP 改按 v0.11.5 输出字节验收。
        if label.ends_with("::test_webp_is_converted_to_png_in_memory") {
            use sha2::{Digest, Sha256};
            assert_eq!(image.ext, "jpg");
            assert_eq!(
                hex::encode(Sha256::digest(&image.data)),
                "bc6914618953659cd2baf1e5a6f9f947cf334b57abbd22217dde1d31b013f8b7"
            );
            continue;
        }
        assert_eq!(image.ext, case["ext"], "{label}");
        if let Some(pixels) = case.get("rgba") {
            let actual =
                image::load_from_memory_with_format(&image.data, image::ImageFormat::Png).unwrap();
            assert_eq!(actual.to_rgba8().into_raw(), decode(pixels), "{label}");
        } else {
            assert_eq!(image.data.as_ref(), decode(&case["image"]), "{label}");
        }
    }
}

/// 跨列父格和内层单元格分别保留两侧内边距，满宽绘图不借用阅读器默认的环绕距离。
#[test]
fn nested_picture_respects_cell_margins() {
    use base64::Engine;
    let bytes =
        docvortex_common::image_encoding::jpeg_rgb(&vec![70; 600 * 60 * 3], 600, 60, 75).unwrap();
    let uri = format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    );
    let table = format!(
        "<table><tr><td colspan='2'><table><tr><td><img src='{uri}'></td><td>B</td></tr></table></td><td>C</td></tr></table>"
    );
    let input = doc(json!([
        {"type":"table","index":0,"content":[{"type":"table_body","index":0,"content":table}]},
        {"type":"image","index":1,"content":[{"type":"image_body","index":1,"image_base64":uri,"content":""}]}
    ]));
    let data = render_docx(&input, &Default::default()).unwrap();
    let text = part(&data, "word/document.xml");
    let tree = roxmltree::Document::parse(&text).unwrap();
    let drawings: Vec<_> = tree
        .descendants()
        .filter(|n| n.tag_name().name() == "inline")
        .collect();
    assert_eq!(drawings.len(), 2);
    for name in ["distL", "distR"] {
        assert_eq!(drawings[0].attribute(name), Some("0"));
        assert_eq!(drawings[1].attribute(name), None);
    }
    assert!(text.contains(r#"<w:tblW w:type="dxa" w:w="6186"/>"#));
    let extent = drawings[0].first_element_child().unwrap();
    assert_eq!(
        extent.attribute("cx").unwrap().parse::<usize>().unwrap(),
        (6186 / 2 - 240) * 635
    );
}

/// 仍按原始列宽判定极窄嵌套表格的可表示性，边距修正不改变原有成功和拒绝边界。
#[test]
fn nested_table_preserves_width_error_boundary() {
    let mut r = Renderer {
        bookmarks: Bookmarks::default(),
        package: Package::default(),
        sources: Default::default(),
    };
    for columns in [99, 100] {
        let deep = format!("<table><tr>{}</tr></table>", "<td>内</td>".repeat(columns));
        let middle = format!(
            "<table><tr><td>{deep}</td>{}</tr></table>",
            "<td>中</td>".repeat(48)
        );
        let outer = format!("<table><tr><td>{middle}</td><td>外</td></tr></table>");
        assert_eq!(r.tables(&outer).is_ok(), columns == 99);
    }
}
