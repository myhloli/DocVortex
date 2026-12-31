//! 分阶段输入、语义生成和原件删除后的复用。
use docvortex::*;
use serde_json::json;
use std::fs;

/// 只在原件仍存在时调用分析。之后的语义生成和归档完全脱离输入文件。
#[test]
fn detached_csv_roundtrip() -> Result<()> {
    let base = tempfile::tempdir()?;
    let src = base.path().join("报 表.CSV");
    let data = "序号,说明\n1,\"跨行\n测试\"\n2,<中文>";
    fs::write(&src, data)?;
    let meta = extract_metadata(&src, MetadataOptions::default())?;
    assert_eq!(meta.source_file_suffix.as_deref(), Some("csv"));
    let input = analyze(&src, ParseOptions::default())?;
    assert_eq!(input.model_json.metadata, meta.metadata);
    assert_eq!(input.model_json.extensions["source_file_suffix"], "csv");
    assert!(input.elapsed_seconds > 0.);
    fs::remove_file(src)?;
    let result = postprocess_document(
        &input,
        PostprocessOptions {
            keep_model_json: true,
            ..Default::default()
        },
    )?;
    assert_eq!(result.model_json.as_ref(), Some(&input.model_json));
    assert!(
        result.to_dict()["pages"][0]["blocks"][0]["content"][0]["content"]
            .as_str()
            .unwrap()
            .contains("&lt;中文&gt;")
    );
    let bundle = base.path().join("report.bundle");
    result.save_bundle(&bundle, false)?;
    let restored = load_bundle(bundle)?;
    assert_eq!(restored.middle_json, result.middle_json);
    assert_eq!(restored.model_json, result.model_json);
    let bytes = parse(
        data.as_bytes(),
        ParseOptions {
            file_suffix: Some("csv".into()),
            ..Default::default()
        },
    )?;
    assert!(
        !bytes
            .middle_json
            .extensions
            .contains_key("source_file_suffix")
    );
    assert_eq!(result.middle_json.pages, bytes.middle_json.pages);
    assert!(bytes.model_json.is_none());
    Ok(())
}
/// 访问文件之前优先报告枚举错误，非 PDF 再检查范围、结构、模式。
#[test]
fn validation_precedence() {
    let mut opts = ParseOptions {
        file_suffix: Some("tsv".into()),
        page_range: "1".into(),
        parse_mode: "bad".into(),
        pdf_structure: "bad".into(),
        ..Default::default()
    };
    assert_eq!(
        analyze("missing", opts.clone()).unwrap_err().code,
        "parse_mode_invalid"
    );
    opts.parse_mode = "txt".into();
    assert_eq!(
        analyze("missing", opts.clone()).unwrap_err().code,
        "pdf_structure_invalid"
    );
    opts.pdf_structure = "off".into();
    assert_eq!(
        analyze(b"A\tB", opts.clone()).unwrap_err().code,
        "page_range_invalid"
    );
    opts.page_range.clear();
    assert_eq!(
        analyze(b"A\tB", opts.clone()).unwrap_err().code,
        "pdf_structure_invalid"
    );
    opts.pdf_structure = "auto".into();
    assert_eq!(
        analyze(b"A\tB", opts).unwrap_err().code,
        "parse_mode_invalid"
    );
    let err = source::resolve_input_suffix(b"", None, Some("htm")).unwrap_err();
    assert_eq!(
        json!(err),
        json!({"code":"file_type_unsupported","message":"Unsupported native input format: htm","param":"file_suffix"})
    )
}
/// 保留选页映射中的损坏占位，不复制现有页或干扰正常诊断。
#[test]
fn selected_broken_pages() -> Result<()> {
    let mut input = analyze(
        b"a,b\n1,2",
        ParseOptions {
            file_suffix: Some("csv".into()),
            ..Default::default()
        },
    )?;
    input.model_json.page_index_map = vec![3];
    for index in [5, 3, 1, 1] {
        input
            .diagnostics
            .push(Diagnostic::new("broken_page", "broken", Some(index)))
    }
    input
        .diagnostics
        .push(Diagnostic::new("warning", "keep", Some(7)));
    let result = postprocess_document(input, PostprocessOptions::default())?;
    assert_eq!(
        result
            .middle_json
            .pages
            .iter()
            .map(|p| p.page_idx)
            .collect::<Vec<_>>(),
        [1, 3, 5]
    );
    assert_eq!(result.diagnostics.len(), 5);
    assert_eq!(result.middle_json.pages[1].blocks.len(), 1);
    assert!(!result.middle_json.is_full_document);
    Ok(())
}
/// 仅路径输入自动建立来源上下文，显式传入的宿主上下文保持不变。
#[test]
fn source_context() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("目录 页面 (1)+@%20~_.-.html");
    fs::write(&path, "<p>source</p>")?;
    let prepared = source::prepare((&path).into(), Some("html"), None, "", false)?;
    let context = prepared.context.unwrap();
    assert_eq!(
        context.local_resource_root.unwrap(),
        dir.path().canonicalize()?
    );
    let uri = context.source_uri.unwrap();
    assert!(uri.contains("%20"));
    // 标题锚点直接散列完整 URI。括号、加号与已有的百分号均须按路径字节编码。
    #[cfg(unix)]
    assert!(
        uri.ends_with("/%E7%9B%AE%E5%BD%95%20%E9%A1%B5%E9%9D%A2%20%281%29%2B%40%2520~_.-.html")
    );
    let host = HtmlSourceContext {
        transport_encoding: Some("gb18030".into()),
        ..Default::default()
    };
    let chosen = source::prepare((&path).into(), Some("html"), Some(&host), "", false)?;
    assert_eq!(chosen.context.as_ref(), Some(&host));
    assert!(
        source::prepare(b"X".into(), Some("html"), None, "", false)?
            .context
            .is_none()
    );
    Ok(())
}

/// 由调用方直接传入非有限框，几何、裁片和编码均须传播同一类错误，不能代之以空素材。
#[test]
fn invalid_pixel_bounds() -> Result<()> {
    use assets::{
        ImageArray, crop_pil_image, encode_crop_as_jpeg_data_uri, encode_crop_as_webp_data_uri,
    };
    use pdf::images::{crop_img, crop_np_img, get_crop_img, get_crop_np_img};
    let img = ImageArray::new(3, 4, 3, [20u8, 30, 90].repeat(12))?;
    for v in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for index in 0..4 {
            let mut b = [0., 0., 1., 1.];
            b[index] = v;
            let expected = geometry::normalize_to_int_bbox(b, None).unwrap_err();
            for error in [
                crop_pil_image(b, &img).unwrap_err(),
                encode_crop_as_jpeg_data_uri(&img, b, 0).unwrap_err(),
                encode_crop_as_webp_data_uri(&img, b, 0).unwrap_err(),
                get_crop_img(b, &img, 1.).unwrap_err(),
                get_crop_np_img(b, &img, 1.).unwrap_err(),
                crop_img(b, &img, [0, 0]).unwrap_err(),
                crop_np_img(b, &img, [0, 0]).unwrap_err(),
            ] {
                assert_eq!(error, expected);
            }
        }
    }
    let frame = [-1., -1., 1., 1.];
    assert_eq!(get_crop_img(frame, &img, 1.)?.size(), [2, 2]);
    assert_eq!(get_crop_np_img(frame, &img, 1.)?.size(), [1, 1]);
    assert_eq!(crop_img(frame, &img, [1, 2])?.1, [1, 2, -1, -1, 1, 1, 4, 6]);
    Ok(())
}

/// 同一像素框的图片与数组语义不同。分别核对越界补黑、反向索引、广播和错误。
#[test]
fn model_crop_inputs() -> Result<()> {
    use assets::ImageArray;
    use pdf::images::{crop_img, crop_np_img};
    let img = ImageArray::new(3, 2, 3, (1u8..=18).collect())?;
    let frame = [-2., 0., -1., 2.];
    let (cut, loc) = crop_np_img(frame, &img, [0, 0])?;
    assert_eq!(cut.pixels(), [4, 5, 6, 13, 14, 15]);
    assert_eq!(loc, [0, 0, -2, 0, -1, 2, 1, 2]);
    assert_eq!(crop_img(frame, &img, [0, 0])?.0.pixels(), [0; 6]);
    let (repeat, _) = crop_np_img([2., 1., 4., 3.], &img, [0, 0])?;
    assert_eq!(repeat.pixels(), [16, 17, 18].repeat(4));
    let error = crop_np_img([1., 0., 5., 2.], &img, [0, 0]).unwrap_err();
    assert_eq!(
        error.message,
        "could not broadcast input array from shape (2,2,3) into shape (2,4,3)"
    );
    let values = ImageArray::new(1, 1, 3, vec![-3.5f32, 256.75, 33.5])?;
    assert_eq!(
        crop_np_img([0., 0., 1., 1.], &values, [0, 0])?.0.pixels(),
        [253, 0, 33]
    );
    assert!(crop_np_img(frame, &img, [usize::MAX, 0]).is_err());
    let flat = [2., 0., 2., 2.];
    assert_eq!(crop_img(flat, &img, [0, 0])?.0.size(), [0, 2]);
    assert_eq!(crop_np_img(flat, &img, [0, 0])?.0.size(), [0, 2]);
    Ok(())
}
