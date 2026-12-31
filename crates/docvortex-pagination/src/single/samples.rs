//! 限制图像过滤器和色彩解释，只对能够无歧义还原的原始像素做 PNG 重封装。
use super::*;
use docvortex_common::image_encoding::png8_profile;
use docvortex_core::png_stream::unfilter_to_rgb;
use libjpeg_turbo_rs::{Decoder, PixelFormat};
pub(super) struct Samples<'a> {
    w: usize,
    h: usize,
    channels: usize,
    bytes: Cow<'a, [u8]>,
    jpeg: bool,
    icc: Option<Vec<u8>>,
}
impl Samples<'_> {
    /// JPEG 在提取阶段保持压缩格式，只有显式读取 RGB 或需要旋转时才解码。
    pub fn rgb(self) -> Checked<ImageArray> {
        let pixels = if self.jpeg {
            let format = if self.channels == 3 {
                PixelFormat::Rgb
            } else {
                PixelFormat::Grayscale
            };
            libjpeg_turbo_rs::decompress_to(&self.bytes, format)
                .map_err(|_| invalid(MALFORMED))?
                .data
        } else {
            self.bytes.into_owned()
        };
        ImageArray::new(self.w, self.h, self.channels, pixels).map_err(Into::into)
    }
    /// PDF 的 /Rotate 以顺时针为正，图像转正入口使用相反方向。
    pub fn payload(mut self, rotation: i32) -> Checked<Vec<u8>> {
        if rotation == 0 && self.jpeg {
            return Ok(self.bytes.into_owned());
        }
        let profile = self.icc.take();
        let img = self.rgb()?;
        let rgb = docvortex_image::rotate_image_to_upright(&img, 360 - rotation)?;
        png8_profile(
            rgb.pixels(),
            rgb.width() as u32,
            rgb.height() as u32,
            rgb.channels(),
            profile.as_deref(),
        )
        .ok_or_else(|| invalid("Failed to encode PDF image").into())
    }
}
/// 校验 DecodeParms 数组与 Filter 的形状，PNG 预测过滤器复用流式 PNG 的相同内核。
fn predicted(doc: &Document, s: &Stream, w: usize, h: usize, c: usize) -> Checked<Vec<u8>> {
    let mut params =
        entry(doc, &s.dict, b"DecodeParms").ok_or(Skip("unsupported_image_predictor"))?;
    if matches!(entry(doc, &s.dict, b"Filter"), Some(Object::Array(_)))
        != matches!(params, Object::Array(_))
    {
        return Err(Skip("mismatched_filter_parameters"));
    }
    if let Object::Array(a) = params
        && a.len() == 1
    {
        params = doc.dereference(&a[0])?.1
    }
    let bad = Skip("unsupported_image_predictor");
    let Ok(d) = params.as_dict() else {
        return Err(bad);
    };
    let get =
        |key: &[u8], default: i64| entry(doc, d, key).map_or(default, |v| v.as_i64().unwrap_or(-1));
    if d.iter().any(|(k, _)| {
        !matches!(
            k.as_slice(),
            b"Predictor" | b"Colors" | b"Columns" | b"BitsPerComponent"
        )
    }) || !(10..=15).contains(&get(b"Predictor", 1))
        || get(b"Colors", 1) != c as i64
        || get(b"Columns", 1) != w as i64
        || get(b"BitsPerComponent", 8) != 8
    {
        return Err(bad);
    }
    let stride = w * c;
    let expected = (stride + 1) * h;
    let raw = inflate(&s.content, expected)?;
    if raw.len() != expected {
        return Err(invalid("Incorrect predicted PDF image length").into());
    }
    let mut prev = vec![0; stride];
    let mut bytes = Vec::with_capacity(stride * h);
    let chunk = (1048576 / (w * 3)).max(1) * (stride + 1);
    for lines in raw.chunks(chunk) {
        let (rgb, next) = unfilter_to_rgb(lines, &prev, w, if c == 3 { 2 } else { 0 }, None, None)
            .map_err(|_| invalid("Invalid PNG row filter in PDF image"))?;
        if c == 3 {
            bytes.extend_from_slice(&rgb)
        } else {
            bytes.extend(rgb.into_iter().step_by(3))
        }
        prev = next;
    }
    Ok(bytes)
}
/// ICC 的 N、备用色域、默认范围以及绘制意图共同决定嵌入颜色是否可复用。
fn color(
    doc: &Document,
    d: &Dictionary,
    intent: &str,
    letterboxed: bool,
) -> Checked<(usize, Option<Vec<u8>>)> {
    let color = d.get_deref(b"ColorSpace", doc)?;
    if let Object::Array(a) = color
        && a.len() == 2
        && name(Some(doc.dereference(&a[0])?.1)) == Some(b"ICCBased".as_slice())
    {
        let stream = doc.dereference(&a[1])?.1.as_stream()?;
        let ds = &stream.dict;
        if entry(doc, ds, b"N").and_then(|x| x.as_i64().ok()) != Some(3)
            || ds.has(b"Range")
            || ds.has(b"Alternate")
                && name(entry(doc, ds, b"Alternate")) != Some(b"DeviceRGB".as_slice())
        {
            return Err(Skip("unsupported_icc_space"));
        }
        let bytes = bounded(doc, stream, 4 * 1024 * 1024)?;
        if (!letterboxed && intent != "/Perceptual") || pdf::validate_intent(intent).is_err() {
            return Err(Skip("unsupported_icc_rendering_intent"));
        }
        return Ok((3, Some(bytes.into_owned())));
    }
    match name(Some(color)) {
        Some(b"DeviceRGB") => Ok((3, None)),
        Some(b"DeviceGray") => Ok((1, None)),
        _ => Err(Skip("unsupported_image_color_space")),
    }
}
/// 先排除像素解释歧义，再按声明的整数尺寸限制解压。JPEG 的颜色配置必须与 PDF 完全相同。
pub(super) fn get<'a>(
    doc: &Document,
    item: &drawing::Drawing<'a>,
    o: &ImagePaginationOptions,
    l: &Limits,
    letterboxed: bool,
) -> Checked<Samples<'a>> {
    let s = item.image;
    let d = &s.dict;
    if [
        "Mask",
        "SMask",
        "SMaskInData",
        "Decode",
        "Alternates",
        "OPI",
        "OC",
    ]
    .iter()
    .any(|k| d.has(k.as_bytes()))
    {
        return Err(Skip("image_mask_or_interpretation"));
    }
    let kind = filter(doc, d)?;
    if !matches!(kind, None | Some(b"FlateDecode" | b"DCTDecode")) {
        return Err(Skip("unsupported_image_filter"));
    }
    for (k, msg) in [
        ("ImageMask", "unsupported_image_samples"),
        ("Interpolate", "interpolated_image"),
    ] {
        if d.has(k.as_bytes())
            && entry(doc, d, k.as_bytes()).and_then(|x| x.as_bool().ok()) != Some(false)
        {
            return Err(Skip(msg));
        }
    }
    if entry(doc, d, b"BitsPerComponent").and_then(|x| x.as_i64().ok()) != Some(8) {
        return Err(Skip("unsupported_image_samples"));
    }
    let dim = |k: &[u8]| {
        entry(doc, d, k)
            .and_then(|x| x.as_i64().ok())
            .filter(|x| *x > 0)
            .map(|x| x as usize)
            .ok_or_else(|| invalid("Invalid PDF image dimensions"))
    };
    let (w, h) = (dim(b"Width")?, dim(b"Height")?);
    if w.checked_mul(h).is_none_or(|n| n > o.max_source_pixels) {
        return Err(limit("PDF image exceeds max_source_pixels").into());
    }
    if w * h > l.single {
        return Err(Skip("image_exceeds_in_memory_pixel_budget"));
    }
    let (a, b) = (item.matrix[0], item.matrix[3] * w as f64 / h as f64);
    if (a - b).abs() > (1e-6 * a.abs().max(b.abs())).max(if letterboxed { 0.001 } else { 0. }) {
        return Err(Skip("nonuniform_image_scale"));
    }
    let (channels, icc) = color(doc, d, item.intent, letterboxed)?;
    if d.has(b"DecodeParms") && kind != Some(b"FlateDecode".as_slice()) {
        return Err(Skip("stream_decode_parameters"));
    }
    let jpeg = kind == Some(b"DCTDecode".as_slice());
    let bytes = if jpeg {
        let reader = Decoder::new(&s.content).map_err(|_| Skip("jpeg_sample_mismatch"))?;
        let header = reader.header();
        if header.width() != w || header.height() != h || header.components.len() != channels {
            return Err(Skip("jpeg_sample_mismatch"));
        }
        if reader.exif_orientation().unwrap_or(1) != 1 {
            return Err(Skip("jpeg_exif_orientation"));
        }
        if reader
            .icc_profile()
            .map_err(|_| Skip("jpeg_pdf_color_profile_mismatch"))?
            != icc
        {
            return Err(Skip("jpeg_pdf_color_profile_mismatch"));
        }
        Cow::Borrowed(s.content.as_slice())
    } else if d.has(b"DecodeParms") {
        Cow::Owned(predicted(doc, s, w, h, channels)?)
    } else {
        let raw = bounded(doc, s, w * h * channels)?;
        if raw.len() != w * h * channels {
            return Err(invalid("PDF image length does not match declared dimensions").into());
        }
        raw
    };
    Ok(Samples {
        w,
        h,
        bytes,
        channels,
        jpeg,
        icc: normalized::profile(icc)?,
    })
}
