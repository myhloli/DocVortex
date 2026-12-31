use docvortex::assets::{
    ImageArray, crop_pil_image, encode_crop_as_jpeg_data_uri, encode_crop_as_webp_data_uri,
    image_size, rotate_image_to_upright,
};
use std::borrow::Cow;
/// 用公开接口构造空图及非空对照，逐角度记录借用与新建结果。
fn main() {
    let src = ImageArray::new(2, 3, 3, [20u8, 30, 90].repeat(6)).unwrap();
    let empty = crop_pil_image([3., 1., 4., 2.], &src).unwrap();
    for (label, pic) in [("empty", &empty), ("source", &src)] {
        for angle in [0, 45, -90, 90, 180, 270] {
            let r = match rotate_image_to_upright(pic, angle) {
                Ok(r) => r,
                Err(err) => {
                    assert_eq!(err.code, "invalid_data");
                    println!("{label} {angle} ValueError {}", err.message);
                    for encode in [encode_crop_as_jpeg_data_uri, encode_crop_as_webp_data_uri] {
                        assert_eq!(encode(pic, [0., 0., 1., 1.], angle).unwrap(), "");
                    }
                    continue;
                }
            };
            let kind = if matches!(r, Cow::Borrowed(_)) {
                "original"
            } else {
                "copy"
            };
            let [w, h] = image_size(&r);
            println!("{label} {angle} {kind} {w} {h}");
            if label == "empty" {
                for encode in [encode_crop_as_jpeg_data_uri, encode_crop_as_webp_data_uri] {
                    assert_eq!(encode(pic, [0., 0., 1., 1.], angle).unwrap(), "");
                }
            }
        }
    }
}
