//! PDF 位图和页面裁片接口。SDK 提供连续的自有像素，保留原协议的图像类型标签。
use super::*;
pub use crate::raster::DEFAULT_PDF_IMAGE_DPI;
use base64::{Engine, engine::general_purpose::STANDARD};
use docvortex_common::geometry::{normalize_to_int_bbox, pixel_bounds};
use docvortex_image::{ImageArray, ImageFormat, encode_image};
use docvortex_schema::IntBBox;
use serde::{Deserialize, Serialize};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ImageType {
    #[default]
    #[serde(rename = "pil_img")]
    Pixels,
    #[serde(rename = "base64_img")]
    Base64,
}
#[derive(Clone, Debug, PartialEq)]
pub enum PageImageData {
    Pixels(ImageArray),
    Base64(String),
}
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedPage {
    pub scale: f64,
    pub data: PageImageData,
}
impl RenderedPage {
    /// 统一处理远程工作进程和进程内输出的两种通道，Base64 模式输出 JPEG 数据 URI。
    pub fn new(value: PdfPageImage, kind: ImageType) -> Result<Self> {
        let data = match kind {
            ImageType::Pixels => PageImageData::Pixels(value.image),
            ImageType::Base64 => {
                let data = encode_image(&value.image, ImageFormat::Jpeg)?.data;
                PageImageData::Base64(format!("data:image/jpeg;base64,{}", STANDARD.encode(data)))
            }
        };
        Ok(Self {
            scale: value.scale,
            data,
        })
    }
}
/// 批量调用的单页入口，返回实际比例和独立位图或 JPEG 数据 URI。
pub fn pdf_page_to_image(
    page: &PdfPage<'_>,
    options: RasterOptions,
    kind: ImageType,
) -> Result<RenderedPage> {
    RenderedPage::new(raster::page_to_image(page, options)?, kind)
}
/// 在数组和图像两种输入上统一校验分配上限。零面积裁片也校验单边尺寸。
fn bitmap_len(w: usize, h: usize, c: usize) -> Result<usize> {
    const LIMIT: usize = 512 * 1024 * 1024;
    w.checked_mul(h)
        .and_then(|n| n.checked_mul(c))
        .filter(|&n| n <= LIMIT && w <= LIMIT && h <= LIMIT)
        .ok_or_else(|| DocumentError::limit("invalid bitmap bounds", None))
}

/// 为越界区域补黑或为模型裁图补白，像素范围以实际图像大小为限。
fn crop_at(
    input: &ImageArray,
    [x, y, r, b]: IntBBox,
    pad: [usize; 2],
    model: bool,
) -> Result<ImageArray> {
    let [px, py] = pad;
    let c = if model { 3 } else { input.channels() };
    let dim = |a: i64, b: i64, p: usize| {
        b.checked_sub(a)
            .and_then(|v| usize::try_from(v).ok())
            .and_then(|n| n.checked_add(p.checked_mul(2)?))
            .ok_or_else(|| invalid("invalid crop dimensions"))
    };
    let (w, h) = (dim(x, r, px)?, dim(y, b, py)?);
    let size = bitmap_len(w, h, c)?;
    if size == 0 {
        return ImageArray::from_crop(w, h, c, Vec::new());
    }
    let mut out = vec![if model { 255 } else { 0 }; size];
    for i in py..h - py {
        let row = &mut out[i * w * c..(i + 1) * w * c];
        if model {
            row[px * c..(w - px) * c].fill(0)
        }
        let source = y + (i - py) as i64;
        if source < 0 || source >= input.height() as i64 {
            continue;
        }
        let (start, end) = (x.max(0), r.min(input.width() as i64));
        if start >= end {
            continue;
        }
        let n = (end - start) as usize;
        let from = (source as usize * input.width() + start as usize) * input.channels();
        let to = (px + (start - x) as usize) * c;
        if input.channels() == c {
            row[to..to + n * c].copy_from_slice(&input.pixels()[from..from + n * c]);
        } else {
            for j in 0..n {
                let k = from + j * input.channels();
                let dst = &mut row[to + j * 3..to + j * 3 + 3];
                if input.channels() < 3 {
                    dst.fill(input.pixels()[k])
                } else {
                    dst.copy_from_slice(&input.pixels()[k..k + 3]);
                }
            }
        }
    }
    ImageArray::new(w, h, c, out)
}
/// 从模型的像素框向外取整，返回裁片和贴回原图所需的八个整数。
pub fn crop_img(
    bbox: Box4,
    image: &ImageArray,
    padding: [usize; 2],
) -> Result<(ImageArray, [i64; 8])> {
    let [x, y, r, b] = pixel_bounds(bbox)?;
    let output = crop_at(image, [x, y, r, b], padding, true)?;
    let info = [
        padding[0] as i64,
        padding[1] as i64,
        x,
        y,
        r,
        b,
        output.width() as i64,
        output.height() as i64,
    ];
    Ok((output, info))
}
/// 按正步长数组切片解析负端点，裁到合法范围。反向区间为空，不能颠倒两端。
fn array_span(start: i64, end: i64, len: usize) -> std::ops::Range<usize> {
    let clip = |v: i64| {
        let n = len as i64;
        (if v < 0 { v + n } else { v }).clamp(0, n) as usize
    };
    let a = clip(start);
    a..clip(end).max(a)
}

/// 数组版模型裁片。按源数组切片和广播赋值，结果为白边八位 RGB，并保留原坐标回投信息。
pub fn crop_np_img<T: docvortex_image::Sample>(
    bbox: Box4,
    image: &ImageArray<T>,
    [px, py]: [usize; 2],
) -> Result<(ImageArray, [i64; 8])> {
    use ndarray::{Array3, ArrayView3, Axis, Zip};
    let [x, y, r, b] = pixel_bounds(bbox)?;
    let extent = |start: i64, end: i64, p: usize| {
        let pad =
            i64::try_from(p).map_err(|_| DocumentError::limit("invalid bitmap bounds", None))?;
        let n = i128::from(end) - i128::from(start) + 2 * i128::from(pad);
        if n < 0 {
            return Err(invalid("negative dimensions are not allowed"));
        }
        usize::try_from(n).map_err(|_| DocumentError::limit("invalid bitmap bounds", None))
    };
    let (w, h) = (extent(x, r, px)?, extent(y, b, py)?);
    bitmap_len(w, h, 3)?;
    let input = ArrayView3::from_shape(
        (image.height(), image.width(), image.channels()),
        image.pixels(),
    )
    .map_err(|e| invalid(e.to_string()))?;
    let cut = input
        .slice_axis_move(Axis(0), array_span(y, b, image.height()).into())
        .slice_axis_move(Axis(1), array_span(x, r, image.width()).into());
    let cut = if image.channels() == 1 {
        cut.index_axis_move(Axis(2), 0).into_dyn()
    } else {
        cut.into_dyn()
    };
    let rows = array_span(py as i64, h as i64 - py as i64, h);
    let cols = array_span(px as i64, w as i64 - px as i64, w);
    let target = [rows.len(), cols.len(), 3];
    let view = cut.broadcast(target).ok_or_else(|| {
        let shape = |a: &[usize]| a.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        invalid(format!(
            "could not broadcast input array from shape ({}) into shape ({})",
            shape(cut.shape()),
            shape(&target)
        ))
    })?;
    let mut out = Array3::from_elem((h, w, 3), 255u8);
    let dest = out
        .view_mut()
        .slice_axis_move(Axis(0), rows.into())
        .slice_axis_move(Axis(1), cols.into());
    // 数组写入八位目标时向零截断并取低八位，和 JPEG 编码前的饱和舍入不同。
    Zip::from(dest)
        .and(view)
        .for_each(|dst, src| *dst = (*src).into().trunc().rem_euclid(256.) as u8);
    let pixels = ImageArray::from_crop(w, h, 3, out.into_raw_vec_and_offset().0)?;
    Ok((
        pixels,
        [px as i64, py as i64, x, y, r, b, w as i64, h as i64],
    ))
}

/// 按图像裁剪语义保留超出源图的黑色边缘。
pub fn get_crop_img(bbox: Box4, image: &ImageArray, scale: f64) -> Result<ImageArray> {
    match normalize_to_int_bbox(bbox.map(|v| v * scale), None)? {
        Some(b) => crop_at(image, b, [0, 0], false),
        None => Ok(ImageArray::empty(image.channels())),
    }
}
/// 按数组切片语义把边界限制在图像内。
pub fn get_crop_np_img(bbox: Box4, image: &ImageArray, scale: f64) -> Result<ImageArray> {
    match normalize_to_int_bbox(
        bbox.map(|v| v * scale),
        Some([image.height(), image.width()]),
    )? {
        Some(b) => crop_at(image, b, [0, 0], false),
        None => Ok(ImageArray::empty(image.channels())),
    }
}
pub use crate::session::{
    get_load_images_threads, get_load_images_timeout, get_pdf_render_backend,
    load_images_from_pdf_bytes_range, load_images_from_pdf_core, shutdown_pdf_render_executor,
};
