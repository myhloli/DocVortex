use docvortex::{
    assets::{
        ImageArray, crop_pil_image, encode_crop_as_jpeg_data_uri, encode_crop_as_webp_data_uri,
    },
    geometry::{BoxInput, normalize_to_int_bbox},
    pdf::images::{crop_img, get_crop_img, get_crop_np_img},
};
/// 对比非有限值在不同坐标、几何结构和图像接口中的处理。
fn main() {
    let img = ImageArray::new(3, 4, 3, [20u8, 30, 90].repeat(12)).unwrap();
    for (j, n) in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY]
        .into_iter()
        .enumerate()
    {
        for i in 0..4 {
            let mut b = [0., 0., 1., 1.];
            b[i] = n;
            let pts = [[b[0], b[1]], [b[2], b[3]]];
            for (op, result) in [
                normalize_to_int_bbox(b, None).map(|_| ()),
                normalize_to_int_bbox(BoxInput::Points(&pts), None).map(|_| ()),
                crop_pil_image(b, &img).map(|_| ()),
                encode_crop_as_jpeg_data_uri(&img, b, 0).map(|_| ()),
                encode_crop_as_webp_data_uri(&img, b, 0).map(|_| ()),
                get_crop_img(b, &img, 1.).map(|_| ()),
                get_crop_np_img(b, &img, 1.).map(|_| ()),
                crop_img(b, &img, [0, 0]).map(|_| ()),
            ]
            .into_iter()
            .enumerate()
            {
                match result {
                    Ok(()) => println!("{j} {i} {op} ok"),
                    Err(e) => {
                        assert_eq!(
                            e.format,
                            if n.is_nan() {
                                None
                            } else {
                                Some(docvortex::schema::FormatException::OverflowError)
                            }
                        );
                        println!("{j} {i} {op} {} {}", e.code, e.message);
                    }
                }
            }
        }
    }
}
