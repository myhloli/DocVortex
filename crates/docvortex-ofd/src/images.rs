use super::{
    geometry::*,
    package::{Archive, El, Element},
    resources::{Resources, Style, no},
    *,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use docvortex_common::{
    assets::validate_decoded_raster_size,
    image_encoding::{decode_jpeg_rgb, jpeg_rgb, png},
    unicode::repr,
};
use image::{DynamicImage, ImageFormat, ImageReader, RgbImage};
use std::io::Cursor;

#[derive(Clone, Debug)]
pub(crate) struct Picture {
    pub bbox: BBox,
    pub payload: Option<String>,
    pub order: usize,
}
/// 将图片内容内联，交由公共后处理统一命名和提取。
pub(crate) fn uri(data: &[u8], kind: &str) -> String {
    format!("data:image/{kind};base64,{}", STANDARD.encode(data))
}
/// 在解码前检查宽高，正交旋转之后按有效透明度选择编码。
fn raster(data: &[u8], alpha: u8, angle: i32) -> Option<String> {
    let reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let format = reader.format()?;
    let (w, h) = reader.into_dimensions().ok()?;
    validate_decoded_raster_size(w, h).ok()?;
    let img = if format == ImageFormat::Jpeg {
        DynamicImage::ImageRgb8(RgbImage::from_raw(w, h, decode_jpeg_rgb(data, w, h)?)?)
    } else {
        image::load_from_memory_with_format(data, format).ok()?
    };
    let img = match angle {
        90 => img.rotate90(),
        180 => img.rotate180(),
        270 => img.rotate270(),
        _ => img,
    };
    let (w, h) = (img.width(), img.height());
    if alpha < 255 || img.color().has_alpha() {
        let mut pixels = img.into_rgba8();
        if alpha < 255 {
            for p in pixels.pixels_mut() {
                p[3] = ((p[3] as u32 * alpha as u32 + 127) / 255) as u8
            }
        }
        Some(uri(&png(&pixels, w, h, true)?, "png"))
    } else {
        Some(uri(&jpeg_rgb(&img.into_rgb8(), w, h, 75)?, "jpeg"))
    }
}
/// 缺失引用是包错误，不支持的变换则保留排序屏障且不输出伪造图片。
pub(crate) fn picture(
    n: El<'_>,
    m: Matrix,
    clip: BBox,
    style: &Style,
    resources: &Resources<'_>,
    archive: &Archive<'_>,
    order: usize,
) -> Result<Option<Picture>> {
    if style.get("Visible").is_some_and(|v| no(v)) {
        return Ok(None);
    }
    let Some(bbox) = rect(n.attr("Boundary"))
        .and_then(|b| transform(b, m))
        .and_then(|b| intersect(b, clip))
    else {
        return Ok(None);
    };
    let Some(resource) = n
        .attribute("ResourceID")
        .filter(|s| !s.is_empty())
        .or(n.attribute("ResouceID"))
    else {
        return Ok(Some(Picture {
            bbox,
            payload: None,
            order,
        }));
    };
    let Some(part) = resource
        .trim()
        .parse()
        .ok()
        .and_then(|id: usize| resources.media.get(&id))
    else {
        let id = n
            .number("ID")
            .map_or_else(|| "None".to_owned(), |x| x.to_string());
        return Err(malformed(format!(
            "ImageObject id={id} references missing media resource {}",
            repr(resource)
        )));
    };
    let data = archive.asset(part, true)?.unwrap();
    let raw = angle(compose(m, matrix(n.attr("CTM"))));
    let a = canonical(raw);
    let (payload, reason) = if data.starts_with(b"\x97JB2\r\n\x1a\n") {
        (None, "unsupported_jbig2")
    } else if a % 90 != 0 || (raw - (raw / 90.).round() * 90.).abs() > 5. {
        (None, "unsupported_image_affine")
    } else {
        let alpha = style
            .get("Alpha")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .unwrap_or(255.) as u8;
        (raster(data, alpha, a), "unsupported_image_payload")
    };
    if payload.is_none() {
        log::warn!("OFD_IMAGE_SKIPPED: code={reason}, part={part:?}")
    }
    Ok(Some(Picture {
        bbox,
        payload,
        order,
    }))
}
