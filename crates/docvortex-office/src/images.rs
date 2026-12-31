//! Office 图片共用接口。WMF/EMF 签名、容器和图形回放均由独立的 metafile-render 处理。
use crate::binary::Bytes;
use base64::{Engine, engine::general_purpose::STANDARD};
use docvortex_common::{assets::validate_decoded_raster_size, image_encoding};
use docvortex_formats::images::{looks_svg, svg_uri};
use image::{ImageFormat, ImageReader};
use metafile_render::{
    MetafileError, MetafileOutputFormat as Output, MetafileRenderResult, MetafileSourceFormat,
    RenderOptions, identify_metafile, render_metafile,
};
use std::{borrow::Cow, io::Cursor, sync::LazyLock};
const DPI: u32 = 200;

/// 统一内联 MIME 与标准 Base64，保留生成的 SVG 后备图片原文。
pub(crate) fn uri(data: &[u8], mime: &str) -> String {
    format!("data:{mime};base64,{}", STANDARD.encode(data))
}
/// 不同平台使用同一张“超出安全限制”图，避免把超限图片误报为普通解码失败。
pub fn limit_placeholder() -> &'static str {
    static IMAGE: LazyLock<String> = LazyLock::new(|| {
        uri(
            include_bytes!("../../../resources/office/limit.jpg"),
            "image/jpeg",
        )
    });
    &IMAGE
}
/// 标准矢量图降级图，静态保存 v0.11.2 的原始图案及提示语。
pub fn vector_placeholder() -> &'static str {
    static IMAGE: LazyLock<String> = LazyLock::new(|| {
        uri(
            include_bytes!("../../../resources/office/vector.jpg"),
            "image/jpeg",
        )
    });
    &IMAGE
}
/// 识别容器中的 WMF/EMF 声明，仅用于选择解码器与失败时的占位行为。
pub fn vector_part(part: &str, mime: &str) -> bool {
    part.rsplit_once('.')
        .is_some_and(|(_, s)| s.eq_ignore_ascii_case("wmf") || s.eq_ignore_ascii_case("emf"))
        || matches!(
            mime.split(';')
                .next()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "image/x-wmf" | "image/wmf" | "image/x-emf" | "image/emf" | "application/x-msmetafile"
        )
}
/// 由 OfficeArt EMU 建议尺寸换算为 200 DPI 像素，忽略不完整或非正提示。
fn hint(size: Option<[i64; 2]>) -> Option<(u64, u64)> {
    let [w, h] = size
        .filter(|v| v[0] > 0 && v[1] > 0)?
        .map(|n| ((n as f64 * DPI as f64 / 914400.).round_ties_even() as u64).max(1));
    Some((w, h))
}
/// 仅 SVG 资源超限可再尝试一次 PNG。格式损坏时直接交给占位路径。
fn vector_with(
    source: MetafileSourceFormat,
    size: Option<[i64; 2]>,
    draw: impl Fn(RenderOptions) -> metafile_render::Result<MetafileRenderResult>,
) -> Option<String> {
    #[cfg(feature = "validation")]
    if docvortex_formats::limit("office.image.render_metafile", 1) == 0 {
        return None;
    }
    let opts = RenderOptions {
        dpi: DPI,
        output_format: Output::Svg,
        size_hint: hint(size),
        ..Default::default()
    };
    let format = match source {
        MetafileSourceFormat::Wmf => "WMF",
        MetafileSourceFormat::Emf => "EMF",
    };
    let result = match draw(opts) {
        Err(e @ MetafileError::ResourceLimit(_)) => {
            log::warn!("Generated {format} SVG cannot be consumed safely: {e}. Falling back to PNG.");
            draw(RenderOptions {
                output_format: Output::Png,
                ..opts
            })
            .inspect_err(|e| log::warn!("Failed to render {format} PNG fallback with metafile-render: {e}. Using placeholder instead."))
            .ok()?
        }
        other => other
            .inspect_err(|e| log::warn!("Failed to render {format} image with metafile-render: {e}. Using placeholder instead."))
            .ok()?,
    };
    if result.partial {
        let codes = result
            .diagnostics
            .iter()
            .map(|d| d.code)
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .take(16)
            .map(docvortex_common::unicode::repr)
            .collect::<Vec<_>>()
            .join(", ");
        log::warn!(
            "Rendered partial {format} image with metafile-render, diagnostics=[{codes}], size={}x{}",
            result.width,
            result.height
        )
    }
    Some(uri(&result.data, result.media_type))
}
/// PNG 主体的扫描行若完整，容忍尾块或 IDAT 校验损坏。头部、通道、像素配额和行长度仍必须有效。
fn rgb_scanlines(data: &[u8], w: u32, h: u32) -> Option<image::DynamicImage> {
    let mut opts = png::DecodeOptions::default();
    opts.set_ignore_crc(true);
    opts.set_ignore_adler32(false);
    let mut input = png::Decoder::new_with_options(Cursor::new(data), opts)
        .read_info()
        .ok()?;
    let info = input.info();
    if info.width != w
        || info.height != h
        || info.interlaced
        || info.color_type != png::ColorType::Rgb
        || info.bit_depth != png::BitDepth::Eight
    {
        return None;
    }
    let mut pixels = Vec::with_capacity(w as usize * h as usize * 3);
    for _ in 0..h {
        let row = input.next_row().ok()??;
        if row.data().len() != w as usize * 3 {
            return None;
        }
        pixels.extend_from_slice(row.data());
    }
    image::RgbImage::from_raw(w, h, pixels).map(image::DynamicImage::ImageRgb8)
}
/// 先验证头部尺寸，再按原位深语义重编码第一帧；灰度、无透明调色板和普通彩色图片使用 JPEG。
fn raster(data: &[u8]) -> Option<String> {
    let input = ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?;
    let format = input.format()?;
    let (w, h) = input.into_dimensions().ok()?;
    validate_decoded_raster_size(w, h).ok()?;
    let rgb = if format == ImageFormat::Jpeg {
        image_encoding::decode_jpeg_rgb(data, w, h)
    } else {
        None
    };
    let rgb = if let Some(v) = rgb {
        v
    } else {
        let img = ImageReader::with_format(Cursor::new(data), format)
            .decode()
            .ok()
            .or_else(|| {
                (format == ImageFormat::Png)
                    .then(|| rgb_scanlines(data, w, h))
                    .flatten()
            })?;
        if w != img.width() || h != img.height() {
            return None;
        }
        let alpha = match format {
            ImageFormat::Gif => gif::DecodeOptions::new()
                .read_info(data)
                .ok()?
                .next_frame_info()
                .ok()??
                .transparent
                .is_some(),
            ImageFormat::Png if data.get(25) == Some(&3) => img.color().has_alpha(),
            ImageFormat::Png => matches!(data.get(25), Some(4 | 6)),
            _ => img.color().has_alpha(),
        };
        if alpha {
            return Some(uri(
                &image_encoding::png(&img.into_rgba8(), w, h, true)?,
                "image/png",
            ));
        }
        img.into_rgb8().into_raw()
    };
    Some(uri(
        &image_encoding::jpeg_rgb(&rgb, w, h, 75)?,
        "image/jpeg",
    ))
}
/// 对已经过文档级公式预算检查的图片进行预览。限额优先级高于图元、SVG 与普通位图。
pub fn serialize_office_image(
    data: &[u8],
    part: &str,
    mime: &str,
    size: Option<[i64; 2]>,
    limited: bool,
) -> Option<String> {
    if limited {
        return Some(limit_placeholder().to_owned());
    }
    if let Some(source) = identify_metafile(data) {
        return Some(
            vector_with(source, size, |opts| render_metafile(data, opts))
                .unwrap_or_else(|| vector_placeholder().to_owned()),
        );
    }
    if vector_part(part, mime) {
        log::warn!(
            "Vector image payload does not match WMF/EMF signature, part_name={}, content_type={}. Using placeholder instead.",
            if part.is_empty() { "None" } else { part },
            if mime.is_empty() { "None" } else { mime },
        );
        return Some(vector_placeholder().to_owned());
    }
    if part.to_ascii_lowercase().ends_with(".svg")
        || mime
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .eq_ignore_ascii_case("image/svg+xml")
        || looks_svg(data)
    {
        return svg_uri(data, None);
    }
    raster(data)
}
/// 裸 DIB 按位深及调色板长度补 BMP 文件头，已有文件头的载荷保持原样。
pub fn ensure_bmp_header(data: &[u8]) -> Cow<'_, [u8]> {
    let header = data.le32(0).unwrap_or_default() as usize;
    if data.starts_with(b"BM")
        || header < 12
        || header > data.len()
        || data.len() > u32::MAX as usize - 14
    {
        return data.into();
    }
    let mut off = header;
    if header >= 40 {
        let bits = data.le16(14).unwrap();
        let count = data.le32(32).unwrap();
        let colors = if count == 0 && bits <= 8 {
            1 << bits
        } else {
            count
        };
        off = off.saturating_add((colors as usize).saturating_mul(4));
    }
    let mut bytes = b"BM".to_vec();
    bytes.extend((14 + data.len() as u32).to_le_bytes());
    bytes.extend([0; 4]);
    bytes.extend((14 + off.min(data.len()) as u32).to_le_bytes());
    bytes.extend_from_slice(data);
    Cow::Owned(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 显式验证首选 SVG、超限回落及尺寸一致，不依赖模拟的图元签名。
    #[test]
    fn retry_png() {
        let data = include_bytes!("../../../tests/fixtures/m1/basic.wmf");
        let value = vector_with(MetafileSourceFormat::Wmf, Some([914400, 457200]), |opts| {
            assert_eq!(opts.size_hint, Some((200, 100)));
            if opts.output_format == Output::Svg {
                return Err(MetafileError::ResourceLimit("测试".into()));
            }
            assert_eq!(opts.output_format, Output::Png);
            render_metafile(data, opts)
        })
        .unwrap();
        assert!(value.starts_with("data:image/png;base64,"));
        assert!(
            vector_with(MetafileSourceFormat::Wmf, None, |opts| {
                assert_eq!(opts.output_format, Output::Svg);
                Err(MetafileError::Malformed("测试".into()))
            })
            .is_none()
        );
        assert_eq!(
            serialize_office_image(b"invalid", "x.emf", "", None, false).as_deref(),
            Some(vector_placeholder())
        );
    }
}
