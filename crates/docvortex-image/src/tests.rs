use super::*;
use std::borrow::Cow;

#[test]
/// 旋转、释放源图和修改输出不影响调用者原始数组，未定义角度不分配。
fn owns_pixels() {
    let src = ImageArray::new(3, 2, 1, vec![1u8, 2, 3, 4, 5, 6]).unwrap();
    assert_eq!(image_size(&src), [3, 2]);
    for angle in [0, 45, -90] {
        assert!(matches!(
            rotate_image_to_upright(&src, angle).unwrap(),
            Cow::Borrowed(_)
        ))
    }
    let rotated = rotate_image_to_upright(&src, 90).unwrap();
    assert_eq!(rotated.shape(), [3, 2]);
    assert_eq!(rotated.pixels(), [3, 6, 2, 5, 1, 4]);
    let mut copy = resize_image(&src, Some(src.size()), Interpolation::Linear, None).unwrap();
    copy.pixels_mut().fill(0);
    assert_eq!(src.pixels()[0], 1);
}
#[test]
/// 从真实无交集裁片进入公开旋转接口。空区域编码在回正之前就应返回空串。
fn rotate_empty_crop() {
    let src = ImageArray::new(2, 3, 3, [20u8, 30, 90].repeat(6)).unwrap();
    let empty = crop_pil_image([3., 1., 4., 2.], &src).unwrap();
    assert_eq!(empty.size(), [0, 0]);
    for angle in [0, 45, -90] {
        assert!(matches!(
            rotate_image_to_upright(&empty, angle),
            Ok(Cow::Borrowed(_))
        ));
    }
    for angle in [90, 180, 270] {
        assert_eq!(
            rotate_image_to_upright(&empty, angle).unwrap_err(),
            invalid("Expected a non-empty image array")
        );
        for encode in [encode_crop_as_jpeg_data_uri, encode_crop_as_webp_data_uri] {
            assert_eq!(encode(&empty, [0., 0., 1., 1.], angle).unwrap(), "");
        }
    }
}

#[test]
/// 空裁片不得交给采样器或编码器，非法通道和位移直接报错。
fn empty_and_invalid() {
    assert!(ImageArray::new(usize::MAX, 9, 3, vec![0u8]).is_err());
    let src = ImageArray::new(3, 2, 1, vec![0; 6]).unwrap();
    assert!(encode_crop_as_webp_data_uri(&src, [0., 0., 1., 1.], 0).is_err());
    assert_eq!(
        encode_crop_as_jpeg_data_uri(&src, [3., 0., 6., 1.], 0).unwrap(),
        ""
    );
    let cropped = crop_pil_image([0., 0., 0., 0.], &src).unwrap();
    assert!(resize_image(&cropped, Some([1, 1]), Interpolation::Area, None).is_err());
    assert!(encode_image(&cropped, ImageFormat::Jpeg).is_err());
    assert!(calculate_contrast(&src, ColorOrder::Rgb).is_err());
    assert!("rgba".parse::<ColorOrder>().is_err());
    assert!("gif".parse::<ImageFormat>().is_err());
    assert!(decode_image(b"broken", true, true).is_none());
}
#[test]
/// 编码器错误后数据仍由调用方拥有，随后的有效图像可以独立解码。
fn encoder_failure() {
    let invalid = ImageArray::new(16_384, 1, 3, vec![77u8; 16_384 * 3]).unwrap();
    assert!(encode_image(&invalid, ImageFormat::Webp).is_err());
    let raw = ImageArray::new(1, 1, 4, vec![1u8, 7, 19, 0]).unwrap();
    let artifact = encode_image(&raw, ImageFormat::Png).unwrap();
    drop(raw);
    let Some(DecodedImage::U8(im)) = decode_image(&artifact.data, false, false) else {
        panic!()
    };
    assert_eq!(im.pixels(), [19, 7, 1, 0]);
    assert_eq!(artifact.mime_type(), "image/png");
    assert_eq!(artifact.extension(), "png");
}
#[test]
/// 零矩阵保持原点取样，拒绝含无穷值的估计点。
fn singular() {
    let image = ImageArray::new(2, 2, 1, vec![21u16, 17, 9, 1]).unwrap();
    let out = warp_image(
        &image,
        [[0.; 3]; 3],
        [3, 3],
        WarpInterpolation::Nearest,
        Border::Constant,
        0.,
    )
    .unwrap();
    assert_eq!(out.pixels(), [21; 9]);
    assert!(affine_matrix([[f32::INFINITY; 2]; 3], [[0.; 2]; 3]).is_err());
    assert!(minimum_rectangle(&[[f32::NAN, 0.]]).is_err());
}
#[test]
/// 同秩浮点值不重建，保留后出现的有符号零和非默认 NaN 载荷。
fn morphology_bits() {
    let special = f32::from_bits(0x7fc00042);
    let im = ImageArray::new(4, 1, 1, vec![0., -0., 1., special]).unwrap();
    let m = morphology(&im, [2, 1], Morphology::Dilate).unwrap();
    assert_eq!(m.pixels()[1].to_bits(), (-0_f32).to_bits());
    assert_eq!(m.pixels()[3].to_bits(), special.to_bits());
}

/// 同一组 RGB、透明通道和高位深像素在各旋转角度下必须编码为相同的裁片。
#[test]
fn rgb_crop_bytes() {
    let bytes: Vec<u8> = (0..3 * 11 * 13).map(|v| (v * 197) as u8).collect();
    let rgba = bytes
        .as_chunks::<3>()
        .0
        .iter()
        .flat_map(|v| [v[0], v[1], v[2], v[0]])
        .collect();
    let wide = bytes.iter().copied().map(u16::from).collect();
    let rgb = ImageArray::new(11, 13, 3, bytes).unwrap();
    let rgba = ImageArray::new(11, 13, 4, rgba).unwrap();
    let wide = ImageArray::new(11, 13, 3, wide).unwrap();
    for angle in [0, 90, 180, 270, 13] {
        for bbox in [[0., 0., 11., 13.], [0., 2.5, 11., 11.], [1., 3., 9.3, 13.]] {
            let webp = encode_crop_as_webp_data_uri(&rgb, bbox, angle).unwrap();
            assert!(webp.starts_with("data:image/webp;base64,"));
            assert_eq!(
                webp,
                encode_crop_as_webp_data_uri(&rgba, bbox, angle).unwrap()
            );
            assert_eq!(
                webp,
                encode_crop_as_webp_data_uri(&wide, bbox, angle).unwrap()
            );
            assert_eq!(
                encode_crop_as_jpeg_data_uri(&rgb, bbox, angle).unwrap(),
                encode_crop_as_jpeg_data_uri(&wide, bbox, angle).unwrap()
            );
        }
    }
}
