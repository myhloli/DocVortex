use super::*;
use docvortex_common::image_encoding::{jpeg_rgb, png8, png8_profile};

/// 使用包含真实深色墨迹和透明边界的可重现像素，无需外部语料。
fn art(w: usize, h: usize) -> Vec<u8> {
    let mut rgb = vec![255; 3 * w * h];
    for y in 0..h {
        if (y % 23) < 6 {
            for x in 12..w - 12 {
                if x % 11 < 8 {
                    let i = 3 * (y * w + x);
                    rgb[i..i + 3].copy_from_slice(&[20, 80, 140]);
                }
            }
        }
    }
    rgb
}

#[test]
/// SDK 直接加载计划不会再次搜索；旧 JPEG 单页必须保留缓存。
fn image_pdf_and_replay() {
    let data = png8(&art(120, 1700), 120, 1700, 3).unwrap();
    let legacy = prepare_image_pdf(&data, None).unwrap();
    assert_eq!(legacy.plan.page_count(), 1);
    assert_eq!(legacy.plan.pixel_encoding, PixelEncoding::LegacyJpeg);
    assert!(replay_image_pdf(&data, &legacy.plan).is_err());
    let output = prepare_image_pdf(&data, Some(Default::default())).unwrap();
    assert!(output.plan.page_count() > 1);
    assert_eq!(
        lopdf::Document::load_mem(&output.pdf_bytes)
            .unwrap()
            .page_iter()
            .count(),
        output.plan.page_count()
    );
    let mut plan: ImagePaginationPlan =
        serde_json::from_slice(&serde_json::to_vec(&output.plan).unwrap()).unwrap();
    assert_eq!(output.plan, plan);
    plan.options.max_search_edges = 1;
    assert_eq!(
        replay_image_pdf(&data, &plan).unwrap().pdf_bytes,
        output.pdf_bytes
    );
    plan.normalized_sha256 = "0".repeat(64);
    assert_eq!(
        replay_image_pdf(&data, &plan).unwrap_err().message,
        pdf::BAD_PIXELS
    );
    assert_eq!(
        replay_image_pdf(b"bad", &plan).unwrap_err().message,
        "Source bytes do not match the frozen plan"
    );
}
#[test]
/// 模拟极小批次，使 zlib 块和行界交错；单图提取与重写保持源 RGB。
fn png_windows_and_rgb() {
    let rgb = art(72, 880);
    let data = png8(&rgb, 72, 880, 3).unwrap();
    let l = Limits {
        threshold: 0,
        batch: 73,
        chunk: 7,
        ..Default::default()
    };
    let result = l
        .prepare(&data, Some(Default::default()), "/Perceptual", true)
        .unwrap();
    assert_eq!(result.plan.normalized_sha256, digest(&rgb));
    assert_eq!(
        result.pdf_bytes,
        l.replay(&data, &result.plan).unwrap().pdf_bytes
    );
    let single = prepare_image_pdf(
        &data,
        Some(ImagePaginationOptions {
            mode: PaginationMode::None,
            ..Default::default()
        }),
    )
    .unwrap();
    let extracted = read_single_image_rgb(&single.pdf_bytes, 72, 72 * 880)
        .unwrap()
        .unwrap();
    assert_eq!(extracted.pixels(), rgb);
    assert!(
        read_single_image_rgb(&single.pdf_bytes, 73, 72 * 880)
            .unwrap()
            .is_none()
    );
    let split =
        prepare_single_image_pdf(&single.pdf_bytes, ImagePaginationOptions::default()).unwrap();
    assert_eq!(split.source_image_bytes.unwrap(), data);
    assert_eq!(split.plan.as_ref().unwrap().normalized_sha256, digest(&rgb));
    let no = prepare_single_image_pdf(&split.pdf_bytes, Default::default()).unwrap();
    assert_eq!(no.reason.as_deref(), Some("page_count"));
    assert_eq!(no.pdf_bytes, split.pdf_bytes);
}
#[test]
/// 颜色配置必须独立冻结。JPEG 透传时字节和 PDF 声明各自保持确定。
fn jpeg_and_profile() {
    let rgb = art(96, 50);
    let jpg = jpeg_rgb(&rgb, 96, 50, 85).unwrap();
    let out = prepare_image_pdf(&jpg, Some(Default::default())).unwrap();
    assert_eq!(out.plan.pixel_encoding, PixelEncoding::PassthroughJpeg);
    let raw = prepare_single_image_pdf(&out.pdf_bytes, Default::default()).unwrap();
    assert_eq!(raw.source_image_bytes.unwrap(), jpg);
    let mut icc = vec![0; 128];
    icc[..4].copy_from_slice(&128u32.to_be_bytes());
    icc[16..20].copy_from_slice(b"RGB ");
    icc[36..40].copy_from_slice(b"acsp");
    let data = png8_profile(&rgb, 96, 50, 3, Some(&icc)).unwrap();
    let doc = prepare_image_pdf(&data, Some(Default::default())).unwrap();
    assert_eq!(doc.plan.normalized_icc_sha256, Some(digest(&icc)));
    let r = prepare_single_image_pdf(&doc.pdf_bytes, Default::default()).unwrap();
    assert_eq!(r.source_image_bytes.unwrap(), data);
}
#[test]
/// 申请大缓冲前先拒绝超预算，CRC 错误和重放错误不混入预算异常。
fn limits_and_damage() {
    let mut data = png8(&art(64, 384), 64, 384, 3).unwrap();
    let o = ImagePaginationOptions {
        max_source_pixels: 64,
        ..Default::default()
    };
    let error = prepare_image_pdf(&data, Some(o)).unwrap_err();
    assert_eq!(error.format, Some(ImagePaginationLimitError));
    assert_eq!(error.message, normalized::SOURCE_LIMIT);
    let last = data.len() - 1;
    data[last] ^= 1;
    let l = Limits {
        threshold: 0,
        ..Default::default()
    };
    assert_eq!(
        l.prepare(&data, Some(Default::default()), "/Perceptual", true)
            .unwrap_err()
            .message,
        "Invalid PNG chunk length or checksum"
    );
}
