//! 从内存解码首帧和转码。颜色顺序仅在数值入口切换，RGB 素材在内部不重排。
use super::*;
use docvortex_common::image_encoding::{decode_jpeg_rgb, indexed_png, jpeg_rgb, png8};
use docvortex_schema::{DocumentError, FormatException};
use image::{
    DynamicImage as Raster, ImageDecoder, ImageFormat as Format, ImageReader, metadata::Orientation,
};
use std::io::Cursor;
use std::str::FromStr;
use webp_turbo::{EncodeOptions, Lossy, PixelFormat, Pixels};

const MAX_PIXELS: u64 = 2 * (1024 * 1024 * 1024 / 12);

#[derive(Copy, Clone, Debug, Default, Serialize, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    #[default]
    Jpeg,
    Png,
    Webp,
}
impl FromStr for ImageFormat {
    type Err = DocumentError;
    /// 严格按原公开格式名选择编码器，拒绝不受支持的简写。
    fn from_str(value: &str) -> Result<Self> {
        match value {
            "jpeg" => Ok(Self::Jpeg),
            "png" => Ok(Self::Png),
            "webp" => Ok(Self::Webp),
            _ => Err(invalid(format!("Unsupported image format: {value}"))),
        }
    }
}
impl ImageFormat {
    /// 返回目标格式对应的标准 MIME。
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
        }
    }
    /// 返回无点的小写扩展名。
    pub fn extension(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Png => "png",
            Self::Webp => "webp",
        }
    }
}
/// 编码后不保留原图、文档或文件句柄。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageArtifact {
    pub data: Vec<u8>,
    pub image_format: ImageFormat,
    pub width: u32,
    pub height: u32,
}
impl ImageArtifact {
    /// 返回实际编码格式的 MIME。
    pub fn mime_type(&self) -> &'static str {
        self.image_format.mime_type()
    }
    /// 生成路径时使用标准扩展名。
    pub fn extension(&self) -> &'static str {
        self.image_format.extension()
    }
}
#[derive(Debug, Clone, PartialEq)]
pub enum DecodedImage {
    Bool(ImageArray<bool>),
    U8(ImageArray),
    U16(ImageArray<u16>),
    F32(ImageArray<f32>),
}

/// 分配前校验尺寸。基线加载 TIFF 时直接应用方向，其余格式仅在调用者请求时转换。
fn open(data: &[u8], orient: bool) -> Option<(Raster, Format)> {
    let reader = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let fmt = reader.format()?;
    if fmt == Format::Tiff
        && let Some(img) = gray_alpha_tiff(data)
    {
        return Some((img, fmt));
    }
    let mut decoder = reader.into_decoder().ok()?;
    let (w, h) = decoder.dimensions();
    if w == 0 || h == 0 || w as u64 * h as u64 > MAX_PIXELS {
        return None;
    }
    let orientation = if orient || fmt == Format::Tiff {
        decoder.orientation().ok()?
    } else {
        Orientation::NoTransforms
    };
    let mut image = match fmt {
        Format::Tiff
            if matches!(
                decoder.original_color_type(),
                image::ExtendedColorType::Cmyk8 | image::ExtendedColorType::Cmyk16
            ) =>
        {
            Raster::ImageRgb8(decode_cmyk_tiff(data, w, h)?)
        }
        Format::Jpeg if decoder.color_type().channel_count() != 1 => {
            let pixels = decode_jpeg_rgb(data, w, h)?;
            Raster::ImageRgb8(image::RgbImage::from_vec(w, h, pixels)?)
        }
        Format::Jpeg => {
            let pixels =
                libjpeg_turbo_rs::decompress_to(data, libjpeg_turbo_rs::PixelFormat::Grayscale)
                    .ok()?;
            Raster::ImageLuma8(image::GrayImage::from_vec(w, h, pixels.data)?)
        }
        Format::WebP => {
            let file = webp_turbo::read(data, webp_turbo::DecodeLimits::new(MAX_PIXELS)).ok()?;
            if file.is_animated() {
                Raster::from_decoder(decoder).ok()?
            } else {
                let pixels = file.to_rgba8(Default::default()).ok()?;
                let rgba = Raster::ImageRgba8(image::RgbaImage::from_vec(w, h, pixels)?);
                if file.has_alpha() {
                    rgba
                } else {
                    Raster::ImageRgb8(rgba.into_rgb8())
                }
            }
        }
        _ => Raster::from_decoder(decoder).ok()?,
    };
    if fmt == Format::Bmp
        && let Ok(bmp) = image::codecs::bmp::BmpDecoder::new(Cursor::new(data))
        && bmp.get_palette().is_some_and(|p| {
            p.len() == 256 && p.iter().enumerate().all(|(i, rgb)| *rgb == [i as u8; 3])
        })
    {
        image = Raster::ImageLuma8(image.into_luma8())
    }
    if fmt == Format::Gif
        && image
            .as_rgba8()
            .is_some_and(|v| v.pixels().all(|p| p[3] == 255))
    {
        image = Raster::ImageRgb8(image.into_rgb8())
    }
    image.apply_orientation(orientation);
    Some((image, fmt))
}
/// 将 RGB 转为 BGR，灰阶透明样本扩展为相同灰阶的四通道图。
fn bgr<T: Copy>(w: u32, h: u32, c: usize, mut raw: Vec<T>) -> Option<ImageArray<T>> {
    if c == 2 {
        let pixels = raw
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect();
        return ImageArray::new(w as usize, h as usize, 4, pixels).ok();
    }
    if c >= 3 {
        for p in raw.chunks_exact_mut(c) {
            p.swap(0, 2)
        }
    }
    ImageArray::new(w as usize, h as usize, c, raw).ok()
}
/// 生成 Pillow RGB 转换所用八位图。单通道整数截断到 255，多通道十六位 PNG 取高字节。
fn compatible(image: Raster) -> Raster {
    let (w, h) = (image.width(), image.height());
    match image {
        Raster::ImageLuma16(v) => Raster::ImageLuma8(image::GrayImage::from_fn(w, h, |x, y| {
            image::Luma([v.get_pixel(x, y)[0].min(255) as u8])
        })),
        Raster::ImageRgb16(v) => Raster::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| {
            image::Rgb(v.get_pixel(x, y).0.map(|v| (v >> 8) as u8))
        })),
        Raster::ImageRgba16(v) => Raster::ImageRgba8(image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba(v.get_pixel(x, y).0.map(|v| (v >> 8) as u8))
        })),
        Raster::ImageLumaA16(v) => {
            Raster::ImageLumaA8(image::GrayAlphaImage::from_fn(w, h, |x, y| {
                image::LumaA(v.get_pixel(x, y).0.map(|v| (v >> 8) as u8))
            }))
        }
        v => v,
    }
}
/// 默认保留通道及位深，指定 color 强制八位 BGR。无效编码或解码失败返回空结果。
pub fn decode_image(data: &[u8], color: bool, apply_orientation: bool) -> Option<DecodedImage> {
    let (image, fmt) = open(data, apply_orientation)?;
    let (w, h) = (image.width(), image.height());
    if color {
        return bgr(w, h, 3, compatible(image).into_rgb8().into_raw()).map(DecodedImage::U8);
    }
    if fmt == Format::Png && data.get(24..26) == Some(&[1, 0][..]) {
        return ImageArray::new(
            w as usize,
            h as usize,
            1,
            image
                .into_luma8()
                .into_raw()
                .into_iter()
                .map(|x| x != 0)
                .collect(),
        )
        .ok()
        .map(DecodedImage::Bool);
    }
    let c = image.color().channel_count() as usize;
    Some(match image {
        Raster::ImageLuma16(v) => DecodedImage::U16(bgr(w, h, c, v.into_raw())?),
        Raster::ImageLumaA16(v) => DecodedImage::U16(bgr(w, h, c, v.into_raw())?),
        Raster::ImageRgb16(v) => DecodedImage::U16(bgr(w, h, c, v.into_raw())?),
        Raster::ImageRgba16(v) => DecodedImage::U16(bgr(w, h, c, v.into_raw())?),
        Raster::ImageRgb32F(v) => DecodedImage::F32(bgr(w, h, c, v.into_raw())?),
        Raster::ImageRgba32F(v) => DecodedImage::F32(bgr(w, h, c, v.into_raw())?),
        v => DecodedImage::U8(bgr(w, h, c, v.into_bytes())?),
    })
}
/// 统一 WebP 快速有损编码，保留透明通道，输入切片严格按 RGB 或 RGBA 解释。
pub(crate) fn webp(raw: &[u8], w: u32, h: u32, alpha: bool) -> Result<Vec<u8>> {
    let options = EncodeOptions::new(Lossy::new(90.).with_method(0));
    let fmt = if alpha {
        PixelFormat::Rgba8
    } else {
        PixelFormat::Rgb8
    };
    webp_turbo::encode(Pixels::new(raw, w, h, fmt), &options).map_err(|e| invalid(e.to_string()))
}
/// 编码已打开的首帧。普通 JPEG 质量为 75，显式 JPEG 裁片单独使用 95。
fn encode(image: Raster, image_format: ImageFormat) -> Result<ImageArtifact> {
    let (w, h) = (image.width(), image.height());
    let data = match image_format {
        ImageFormat::Jpeg => jpeg_rgb(&compatible(image).into_rgb8(), w, h, 75)
            .ok_or_else(|| invalid("JPEG encoding failed"))?,
        ImageFormat::Webp => {
            let alpha = image.color().has_alpha();
            let raw = if alpha {
                compatible(image).into_rgba8().into_raw()
            } else {
                compatible(image).into_rgb8().into_raw()
            };
            webp(&raw, w, h, alpha)?
        }
        ImageFormat::Png => {
            let image = if image.as_luma16().is_some() {
                image
            } else {
                compatible(image)
            };
            if image.color().bits_per_pixel() == image.color().channel_count() as u16 * 8 {
                png8(
                    image.as_bytes(),
                    w,
                    h,
                    image.color().channel_count() as usize,
                )
                .ok_or_else(|| invalid("PNG encoding failed"))?
            } else {
                let mut buffer = Cursor::new(Vec::new());
                image
                    .write_to(&mut buffer, Format::Png)
                    .map_err(|e| invalid(e.to_string()))?;
                buffer.into_inner()
            }
        }
    };
    Ok(ImageArtifact {
        data,
        image_format,
        width: w,
        height: h,
    })
}
/// 编码灰度、灰度透明、RGB 或 RGBA 数组，外部保留原图所有权。
pub fn encode_image(image: &ImageArray, image_format: ImageFormat) -> Result<ImageArtifact> {
    image.check()?;
    let [w, h] = image.size().map(|n| n as u32);
    let raw = image.pixels.clone();
    let raster = match image.channels {
        1 => image::GrayImage::from_vec(w, h, raw).map(Raster::ImageLuma8),
        2 => image::GrayAlphaImage::from_vec(w, h, raw).map(Raster::ImageLumaA8),
        3 => image::RgbImage::from_vec(w, h, raw).map(Raster::ImageRgb8),
        _ => image::RgbaImage::from_vec(w, h, raw).map(Raster::ImageRgba8),
    };
    encode(
        raster.ok_or_else(|| invalid("Image dimensions out of range"))?,
        image_format,
    )
}
/// 直接转码内存素材。通过类型化错误报告无法识别的输入，不暴露进程内对象地址。
pub fn transcode_image(data: &[u8], image_format: ImageFormat) -> Result<ImageArtifact> {
    if image_format == ImageFormat::Png
        && data.starts_with(b"GIF")
        && let Some(artifact) = gif_to_png(data)
    {
        return Ok(artifact);
    }
    let (image, fmt) = open(data, false).ok_or_else(|| {
        DocumentError::format(
            FormatException::UnidentifiedImageError,
            "cannot identify image file",
        )
    })?;
    // 原入口只为 JPEG 主动转换颜色模式，PNG 写入器必须拒绝原始四色素材。
    if image_format == ImageFormat::Png && is_cmyk(data, fmt) {
        return Err(std::io::Error::other("cannot write mode CMYK as PNG").into());
    }
    encode(image, image_format)
}

/// 解码已经校验了图片。仅在转 PNG 时查询文件头，避免误把带透明通道的 RGB 当成四色印刷。
fn is_cmyk(data: &[u8], fmt: Format) -> bool {
    match fmt {
        Format::Jpeg => libjpeg_turbo_rs::probe(data).is_ok_and(|info| info.components == 4),
        Format::Tiff => tiff::decoder::Decoder::new(Cursor::new(data))
            .and_then(|mut d| d.colortype())
            .is_ok_and(|c| matches!(c, tiff::ColorType::CMYK(_))),
        _ => false,
    }
}

/// 在已校验的尺寸下直接读取 CMYK 样本。按原始八位通道与黑版计算反射色，避免浮点截断的色差。
#[doc(hidden)]
pub fn decode_cmyk_tiff(data: &[u8], width: u32, height: u32) -> Option<image::RgbImage> {
    use tiff::decoder::{Decoder, DecodingResult};
    let mut decoder = Decoder::new(Cursor::new(data)).ok()?;
    if decoder.dimensions().ok()? != (width, height)
        || !matches!(decoder.colortype().ok()?, tiff::ColorType::CMYK(8 | 16))
    {
        return None;
    }
    let n = (width as usize).checked_mul(height as usize)?;
    let size = n.checked_mul(4)?;
    let mut pixels = match decoder.read_image().ok()? {
        DecodingResult::U8(v) if v.len() == size => v,
        DecodingResult::U16(v) if v.len() == size => {
            v.into_iter().map(|c| (c >> 8) as u8).collect()
        }
        _ => return None,
    };
    for i in 0..n {
        let k = 255 - u32::from(pixels[4 * i + 3]);
        for j in 0..3 {
            let ink = u32::from(pixels[4 * i + j]);
            pixels[3 * i + j] = (((255 - ink) * k + 127) / 255) as u8;
        }
    }
    pixels.truncate(n * 3);
    image::RgbImage::from_raw(width, height, pixels)
}

/// TIFF 解码器将额外透明通道暴露为多波段，确认灰度和未预乘透明标志后还原两通道。
fn gray_alpha_tiff(data: &[u8]) -> Option<Raster> {
    use tiff::{
        decoder::{Decoder, DecodingResult},
        tags::Tag,
    };
    let mut d = Decoder::new(Cursor::new(data)).ok()?;
    if !matches!(
        d.colortype().ok()?,
        tiff::ColorType::Multiband {
            bit_depth: 8,
            num_samples: 2
        }
    ) || d.get_tag_u32(Tag::PhotometricInterpretation).ok()? != 1
        || d.get_tag_u32_vec(Tag::ExtraSamples).ok()? != [2]
    {
        return None;
    }
    let (w, h) = d.dimensions().ok()?;
    if w as u64 * h as u64 > MAX_PIXELS {
        return None;
    }
    let DecodingResult::U8(v) = d.read_image().ok()? else {
        return None;
    };
    let mut out = Raster::ImageLumaA8(image::GrayAlphaImage::from_vec(w, h, v)?);
    if let Ok(n) = d.get_tag_unsigned::<u8>(Tag::Orientation)
        && let Some(o) = Orientation::from_exif(n)
    {
        out.apply_orientation(o)
    }
    Some(out)
}

/// 完整首帧直接转存 GIF 色表。带画布偏移的帧交给普通合成路径。
fn gif_to_png(data: &[u8]) -> Option<ImageArtifact> {
    let mut decoder = gif::DecodeOptions::new()
        .read_info(Cursor::new(data))
        .ok()?;
    let (w, h) = (decoder.width() as u32, decoder.height() as u32);
    if w as u64 * h as u64 > MAX_PIXELS {
        return None;
    }
    let global = decoder.global_palette().map(Vec::from);
    let frame = decoder.read_next_frame().ok()??;
    if frame.left != 0 || frame.top != 0 || frame.width as u32 != w || frame.height as u32 != h {
        return None;
    }
    let colors = frame.palette.as_ref().or(global.as_ref())?;
    let mut alpha = vec![];
    if let Some(index) = frame.transparent {
        alpha.resize(index as usize, 255);
        alpha.push(0)
    }
    let data = indexed_png(&frame.buffer, w, h, colors, &alpha)?;
    Some(ImageArtifact {
        data,
        image_format: ImageFormat::Png,
        width: w,
        height: h,
    })
}
