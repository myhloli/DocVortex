//! 元信息与像素各读一次。先核验源预算，再申请解码内存，JPEG 缩略直接在逆变换时生效。
use super::*;
use image::{
    ColorType, DynamicImage, ImageDecoder, ImageFormat, ImageReader, metadata::Orientation,
};
use libjpeg_turbo_rs::{Decoder, PixelFormat, ScalingFactor};
use std::io::Cursor;
pub(crate) const BAD_ICC: &str = "Unsupported or malformed RGB ICC profile";
pub(crate) const MULTI: &str = "Image pagination supports single-frame sources only";
pub(crate) const SOURCE_LIMIT: &str = "Decoded source exceeds max_source_pixels";
const UNKNOWN: &str = "Cannot identify image input";
/// 保持归一化原图、颜色信息和可选的 JPEG 透传数据的共同生命周期。
pub(crate) struct Normalized<'a> {
    pub rgb: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub mode: &'static str,
    pub orientation: i32,
    pub profile: Option<Vec<u8>>,
    pub jpeg: Option<&'a [u8]>,
}

impl Limits {
    /// 源预算优先于内存预算，控制两种错误的稳定先后次序。
    pub(crate) fn check(&self, pixels: usize, max: usize) -> Result<()> {
        if pixels > max {
            return Err(limit(SOURCE_LIMIT));
        }
        if pixels > self.memory {
            return Err(limit("Non-streaming source exceeds in-memory pixel budget"));
        }
        Ok(())
    }
    /// 分辨率警告被提升为异常的情形只供跨实现对照验证。
    fn check_decode(&self, n: usize, max: usize) -> Result<()> {
        self.check(n, max)?;
        if self.warning_pixels.is_some_and(|lim| n > lim) {
            return Err(limit("Pillow rejected the decoded source size"));
        }
        Ok(())
    }
}
/// 仅 RGB 图像使用嵌入配置，校验长度、数据色域与格式签名。
pub(crate) fn profile(bytes: Option<Vec<u8>>) -> Result<Option<Vec<u8>>> {
    let Some(p) = bytes.filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    if !(128..=4 * 1024 * 1024).contains(&p.len())
        || p[..4] != (p.len() as u32).to_be_bytes()
        || &p[16..20] != b"RGB "
        || &p[36..40] != b"acsp"
    {
        return Err(invalid(BAD_ICC));
    }
    Ok(Some(p))
}
/// JPEG 基线 SOF0 之前只允许表、重启间隔、注释和 APP 标记。
pub(crate) fn baseline(data: &[u8]) -> bool {
    if !data.starts_with(&[255, 216, 255]) {
        return false;
    }
    let mut off = 2;
    while off + 4 <= data.len() && data[off] == 255 {
        match data[off + 1] {
            255 => {
                off += 1;
                continue;
            }
            192 => return true,
            196 | 219 | 221 | 254 | 224..=239 => {}
            _ => return false,
        }
        let len = u16::from_be_bytes([data[off + 2], data[off + 3]]) as usize;
        if len < 2 {
            return false;
        }
        off += 2 + len;
    }
    false
}
/// 只有普通基线 JPEG 可按 1/2、1/4、1/8 取样。重放由冻结尺寸指定比例。
pub(crate) fn draft(
    data: &[u8],
    max: usize,
    limits: &Limits,
    frozen: Option<[usize; 2]>,
) -> Result<(usize, Option<[usize; 2]>)> {
    if !baseline(data) {
        return Ok((1, None));
    }
    if let Ok(info) = libjpeg_turbo_rs::probe(data) {
        let (w, h) = (info.width, info.height);
        if w * h > max {
            return Err(limit(SOURCE_LIMIT));
        }
        if frozen.is_none() && w * h <= limits.memory {
            return Ok((1, None));
        }
        for d in [2, 4, 8] {
            if w.min(h) < d {
                break;
            }
            let size = [w.div_ceil(d), h.div_ceil(d)];
            if frozen.map_or(size[0] * size[1] <= limits.memory, |s| s == size) {
                return Ok((d, Some([w, h])));
            }
        }
        if frozen.is_some() {
            return Err(invalid("JPEG draft does not match the frozen geometry"));
        }
    }
    Ok((1, None))
}
/// libjpeg 返回的是反相 Adobe CMYK。先按 255 精确舍入合成 K，再按 EXIF 翻转。
fn jpeg<'a>(
    data: &'a [u8],
    max: usize,
    limits: &Limits,
    divisor: usize,
    icc: bool,
) -> Result<Normalized<'a>> {
    let mut d = Decoder::new(data).map_err(|_| invalid(UNKNOWN))?;
    let header = d.header();
    let (w, h) = (
        header.width().div_ceil(divisor),
        header.height().div_ceil(divisor),
    );
    limits.check_decode(w * h, max)?;
    let mode = match header.components.len() {
        1 => "L",
        3 => "RGB",
        4 => "CMYK",
        _ => return Err(invalid(UNKNOWN)),
    };
    let orientation = d.exif_orientation().unwrap_or(1);
    let embedded = if mode == "RGB" {
        d.icc_profile().map_err(|_| invalid(BAD_ICC))?
    } else {
        None
    };
    let can_pass = mode == "RGB"
        && orientation == 1
        && divisor == 1
        && baseline(data)
        && embedded.as_ref().is_none_or(|s| !s.is_empty());
    let profile = if icc { profile(embedded)? } else { None };
    d.set_output_format(if mode == "CMYK" {
        PixelFormat::Cmyk
    } else {
        PixelFormat::Rgb
    });
    d.set_scale(ScalingFactor::try_new(1, divisor as u32).map_err(|_| invalid(UNKNOWN))?);
    let mut result = d.decode_image().map_err(|e| invalid(e.to_string()))?;
    if result.width != w || result.height != h {
        return Err(invalid(UNKNOWN));
    }
    if mode == "CMYK" {
        for i in 0..w * h {
            let k = result.data[i * 4 + 3] as u32;
            for j in 0..3 {
                let value = result.data[i * 4 + j] as u32;
                result.data[i * 3 + j] = ((value * k + 127) / 255) as u8;
            }
        }
        result.data.truncate(3 * w * h);
    }
    let pixels = image::RgbImage::from_raw(w as u32, h as u32, result.data)
        .ok_or_else(|| invalid(UNKNOWN))?;
    let mut img = DynamicImage::ImageRgb8(pixels);
    img.apply_orientation(Orientation::from_exif(orientation).unwrap_or(Orientation::NoTransforms));
    Ok(Normalized {
        width: img.width() as usize,
        height: img.height() as usize,
        rgb: img.into_rgb8().into_raw(),
        mode,
        orientation: orientation.into(),
        profile,
        jpeg: can_pass.then_some(data),
    })
}
/// PNG 文本中的原始 EXIF 字节必须经标准方向解码，损坏时保留默认朝向。
fn raw_exif(text: &str) -> Option<Orientation> {
    let s: String = text.lines().skip(3).collect();
    let e = hex::decode(s.trim()).ok()?;
    Orientation::from_exif_chunk(e.strip_prefix(b"Exif\0\0").unwrap_or(&e))
}
/// 普通图片路径补充识别文本中的 EXIF 和 XMP。流式处理遇到这些元数据会主动退出。
fn png_orientation(info: &png::Info<'_>) -> Option<Orientation> {
    for x in &info.uncompressed_latin1_text {
        if x.keyword == "Raw profile type exif" {
            return raw_exif(&x.text);
        }
    }
    for x in &info.compressed_latin1_text {
        if x.keyword == "Raw profile type exif" {
            return raw_exif(&x.get_text().ok()?);
        }
    }
    for x in &info.utf8_text {
        if x.keyword == "XML:com.adobe.xmp" {
            let text = x.get_text().ok()?;
            let n = text
                .split_once("<tiff:Orientation>")
                .or_else(|| text.split_once("tiff:Orientation=\""))?
                .1
                .as_bytes()
                .first()?
                .checked_sub(b'0')?;
            return Orientation::from_exif(n);
        }
    }
    None
}
/// 校验首帧之外的图像目录，PNG 优先取容器原色型，避免将调色板误报成 RGBA。
fn descriptor(
    data: &[u8],
    fmt: ImageFormat,
    color: ColorType,
    orientation: &mut Orientation,
) -> Result<&'static str> {
    let cursor = Cursor::new(data);
    let multi = match fmt {
        ImageFormat::Png => {
            let p = png::Decoder::new(cursor)
                .read_info()
                .map_err(|_| invalid(UNKNOWN))?;
            let info = p.info();
            if info
                .animation_control
                .is_some_and(|c| c.num_frames != 1 || info.frame_control.is_none())
            {
                return Err(invalid(MULTI));
            }
            if *orientation == Orientation::NoTransforms
                && let Some(orient) = png_orientation(info)
            {
                *orientation = orient;
            }
            return Ok(match info.color_type {
                png::ColorType::Indexed => "P",
                png::ColorType::Rgb => "RGB",
                png::ColorType::Rgba => "RGBA",
                png::ColorType::GrayscaleAlpha => "LA",
                png::ColorType::Grayscale => match info.bit_depth {
                    png::BitDepth::One => "1",
                    png::BitDepth::Sixteen => "I;16",
                    _ => "L",
                },
            });
        }
        ImageFormat::Tiff => tiff::decoder::Decoder::new(cursor).is_ok_and(|d| d.more_images()),
        ImageFormat::Gif => {
            let mut g = gif::DecodeOptions::new()
                .read_info(cursor)
                .map_err(|_| invalid(UNKNOWN))?;
            let _ = g.read_next_frame().map_err(|_| invalid(UNKNOWN))?;
            if g.next_frame_info().map_err(|_| invalid(UNKNOWN))?.is_some() {
                return Err(invalid(MULTI));
            }
            return Ok("P");
        }
        ImageFormat::WebP => {
            image::codecs::webp::WebPDecoder::new(cursor).is_ok_and(|d| d.has_animation())
        }
        _ => false,
    };
    if multi {
        return Err(invalid(MULTI));
    }
    Ok(match color {
        ColorType::L8 => "L",
        ColorType::La8 => "LA",
        ColorType::L16 => "I;16",
        ColorType::Rgba8 | ColorType::Rgba16 | ColorType::La16 | ColorType::Rgba32F => "RGBA",
        _ => "RGB",
    })
}
/// 处理透明键、透明通道与高位深。旧入口丢弃 alpha，新入口在白底上合成。
fn rgb(img: DynamicImage, matte: bool) -> Vec<u8> {
    match img {
        DynamicImage::ImageLuma16(l) => l
            .as_raw()
            .iter()
            .flat_map(|&c| [c.min(255) as u8; 3])
            .collect(),
        DynamicImage::ImageRgb16(r) => r.as_raw().iter().map(|&x| (x >> 8) as u8).collect(),
        DynamicImage::ImageRgba16(r) => rgb(
            DynamicImage::ImageRgba8(
                image::RgbaImage::from_raw(
                    r.width(),
                    r.height(),
                    r.as_raw().iter().map(|&x| (x >> 8) as u8).collect(),
                )
                .expect("已知的完整像素缓冲"),
            ),
            matte,
        ),
        _ if !matte || !img.color().has_alpha() => img.into_rgb8().into_raw(),
        _ => {
            let mut bytes = img.into_rgba8().into_raw();
            for i in 0..bytes.len() / 4 {
                let a = bytes[4 * i + 3] as u32;
                for j in 0..3 {
                    bytes[3 * i + j] =
                        ((bytes[4 * i + j] as u32 * a + 255 * (255 - a) + 127) / 255) as u8
                }
            }
            bytes.truncate(bytes.len() / 4 * 3);
            bytes
        }
    }
}
/// 还原图像源。非 JPEG 由格式专用解码器读首帧，读像素前检查尺寸和帧数。
pub(crate) fn open<'a>(
    data: &'a [u8],
    max: usize,
    limits: &Limits,
    matte: bool,
    divisor: usize,
    icc: bool,
) -> Result<Normalized<'a>> {
    if data.is_empty() {
        return Err(invalid("Expected non-empty image bytes"));
    }
    if data.starts_with(&[255, 216, 255]) {
        return jpeg(data, max, limits, divisor, icc);
    }
    let reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .map_err(|_| invalid(UNKNOWN))?;
    let fmt = reader.format().ok_or_else(|| invalid(UNKNOWN))?;
    let mut decoder = reader.into_decoder().map_err(|_| invalid(UNKNOWN))?;
    let (w, h) = decoder.dimensions();
    limits.check_decode(w as usize * h as usize, max)?;
    let mut orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let decoded_mode = descriptor(data, fmt, decoder.color_type(), &mut orientation)?;
    // TIFF 通用解码器已经把 CMYK 映射为 RGB，冻结计划仍需使用源颜色模式和精确舍入的像素。
    let cmyk = fmt == ImageFormat::Tiff
        && matches!(
            decoder.original_color_type(),
            image::ExtendedColorType::Cmyk8 | image::ExtendedColorType::Cmyk16
        );
    let mode = if cmyk { "CMYK" } else { decoded_mode };
    let profile = if icc && matches!(mode, "RGB" | "RGBA" | "P") {
        profile(decoder.icc_profile().map_err(|_| invalid(BAD_ICC))?)?
    } else {
        None
    };
    let mut img = if cmyk {
        DynamicImage::ImageRgb8(
            docvortex_image::decode_cmyk_tiff(data, w, h).ok_or_else(|| invalid(UNKNOWN))?,
        )
    } else {
        DynamicImage::from_decoder(decoder).map_err(|e| invalid(e.to_string()))?
    };
    img.apply_orientation(orientation);
    Ok(Normalized {
        width: img.width() as usize,
        height: img.height() as usize,
        mode,
        orientation: orientation.to_exif().into(),
        rgb: rgb(img, matte),
        profile,
        jpeg: None,
    })
}
