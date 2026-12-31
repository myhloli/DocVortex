//! 素材接口中的像素裁片和相对页面裁片使用不同坐标空间。
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use docvortex_common::{geometry::normalize_to_int_bbox, image_encoding::jpeg_rgb};
use docvortex_schema::BBox;
use std::borrow::Cow;

/// 仅对 90°、180°、270° 的页面方向回正，实际旋转时拒绝空图。其余角度直接借用输入。
pub fn rotate_image_to_upright<T: Copy>(
    image: &ImageArray<T>,
    angle: i32,
) -> Result<Cow<'_, ImageArray<T>>> {
    let [w, h] = image.size();
    let (width, height) = match angle {
        90 | 270 => (h, w),
        180 => (w, h),
        _ => return Ok(Cow::Borrowed(image)),
    };
    if image.pixels.is_empty() {
        return Err(invalid("Expected a non-empty image array"));
    }
    let c = image.channels;
    let mut pixels = Vec::with_capacity(image.pixels.len());
    for y in 0..height {
        for x in 0..width {
            let (u, v) = match angle {
                90 => (w - 1 - y, x),
                180 => (w - 1 - x, h - 1 - y),
                _ => (y, h - 1 - x),
            };
            let start = (v * w + u) * c;
            pixels.extend_from_slice(&image.pixels[start..start + c]);
        }
    }
    Ok(Cow::Owned(ImageArray {
        width,
        height,
        channels: c,
        pixels,
    }))
}
/// 在实际图像边界上向外取整，逐行提取完整像素，保留通道及位深。
fn crop<T: Copy>(image: &ImageArray<T>, bbox: BBox) -> Result<Option<ImageArray<T>>> {
    let c = image.channels;
    let Some(bounds) = normalize_to_int_bbox(bbox, Some([image.height, image.width]))? else {
        return Ok(None);
    };
    let [x, y, r, b] = bounds.map(|n| n as usize);
    let mut pixels = Vec::with_capacity((r - x) * (b - y) * c);
    for j in y..b {
        let i = j * image.width;
        pixels.extend_from_slice(&image.pixels[(i + x) * c..(i + r) * c]);
    }
    Ok(Some(ImageArray {
        width: r - x,
        height: b - y,
        channels: c,
        pixels,
    }))
}
/// 按归一化页面坐标截取区域，完全越界时返回空图，非有限坐标返回取整错误。
pub fn crop_pil_image<T: Copy>([x, y, r, b]: BBox, image: &ImageArray<T>) -> Result<ImageArray<T>> {
    let (w, h) = (image.width as f64, image.height as f64);
    Ok(crop(image, [x * w, y * h, r * w, b * h])?
        .unwrap_or_else(|| ImageArray::empty(image.channels)))
}
/// 显式的 RGB 裁片先回正、忽略透明通道、饱和偶数舍入，再按约定压缩。
fn uri<T: Sample>(
    image: &ImageArray<T>,
    bbox: BBox,
    angle: i32,
    format: ImageFormat,
) -> Result<String> {
    let Some(cropped) = crop(image, bbox)? else {
        return Ok(String::new());
    };
    let img = rotate_image_to_upright(&cropped, angle)?;
    if !matches!(img.channels, 3 | 4) {
        return Err(invalid("Expected a non-empty three- or four-channel image"));
    }
    // PDF 裁片通常已经是连续八位 RGB。借用回正后的缓冲，避免再复制并逐值转换整张图。
    let pixels = if img.channels == 3 && std::any::TypeId::of::<T>() == std::any::TypeId::of::<u8>()
    {
        Cow::Borrowed(bytemuck::cast_slice::<T, u8>(&img.pixels))
    } else {
        let mut bytes = Vec::with_capacity(img.pixels.len() / img.channels * 3);
        bytes.extend(
            img.pixels
                .chunks_exact(img.channels)
                .flat_map(|p| p[..3].iter().map(|x| (*x).into().round_ties_even() as u8)),
        );
        Cow::Owned(bytes)
    };
    let [w, h] = img.size().map(|v| v as u32);
    let data = match format {
        ImageFormat::Jpeg => match jpeg_rgb(&pixels, w, h, 95) {
            Some(bytes) => bytes,
            None => return Ok(String::new()),
        },
        ImageFormat::Webp => codec::webp(&pixels, w, h, false)?,
        ImageFormat::Png => unreachable!(),
    };
    let mut uri = format!("data:{};base64,", format.mime_type());
    STANDARD.encode_string(&data, &mut uri);
    Ok(uri)
}
/// 按源像素坐标裁剪，显式 JPEG 使用 4:2:0 采样和质量 95。
pub fn encode_crop_as_jpeg_data_uri<T: Sample>(
    image: &ImageArray<T>,
    bbox: BBox,
    angle: i32,
) -> Result<String> {
    uri(image, bbox, angle, ImageFormat::Jpeg)
}
/// 按源像素坐标裁剪，WebP 使用质量 90 和最快编码方法。
pub fn encode_crop_as_webp_data_uri<T: Sample>(
    image: &ImageArray<T>,
    bbox: BBox,
    angle: i32,
) -> Result<String> {
    uri(image, bbox, angle, ImageFormat::Webp)
}

/// 采用八个累加通道按单精度统计，避免极小方差被提升精度改变最终舍入。
fn sum32(a: &[f32]) -> f32 {
    if a.len() < 8 {
        return a.iter().sum();
    }
    if a.len() > 128 {
        let mid = (a.len() / 2) & !7;
        return sum32(&a[..mid]) + sum32(&a[mid..]);
    }
    let mut acc = [0.; 8];
    let (rows, remainder) = a.as_chunks::<8>();
    for row in rows {
        for (v, x) in acc.iter_mut().zip(row) {
            *v += x
        }
    }
    let s = ((acc[0] + acc[1]) + (acc[2] + acc[3])) + ((acc[4] + acc[5]) + (acc[6] + acc[7]));
    remainder.iter().fold(s, |a, b| a + b)
}
/// 返回按亮度计算的相对标准差。浮点分支按原统计路径避免引入融合乘加。
pub fn calculate_contrast<T: Sample>(image: &ImageArray<T>, order: ColorOrder) -> Result<f64> {
    if !matches!(image.channels, 3 | 4) || image.pixels.is_empty() {
        return Err(invalid("Expected a non-empty three- or four-channel image"));
    }
    let ratio = if size_of::<T>() == 4 {
        let (r, b) = if order == ColorOrder::Rgb {
            (0, 2)
        } else {
            (2, 0)
        };
        let mut gray: Vec<_> = image
            .pixels
            .chunks_exact(image.channels)
            .map(|p| {
                p[r].into() as f32 * 0.299 + p[1].into() as f32 * 0.587 + p[b].into() as f32 * 0.114
            })
            .collect();
        let n = gray.len() as f32;
        let mean = sum32(&gray) / n;
        for v in &mut gray {
            *v = (*v - mean).powi(2)
        }
        ((sum32(&gray) / n).sqrt() / (mean + 1e-6)) as f64
    } else {
        let mut gray: Vec<f64> = gray_image(image, order)?
            .pixels
            .into_iter()
            .map(Into::into)
            .collect();
        let n = gray.len() as f64;
        let mean = shape::sum(&gray) / n;
        for v in &mut gray {
            *v = (*v - mean).powi(2)
        }
        (shape::sum(&gray) / n).sqrt() / (mean + 1e-6)
    };
    Ok(format!("{ratio:.2}").parse().unwrap_or(ratio))
}
