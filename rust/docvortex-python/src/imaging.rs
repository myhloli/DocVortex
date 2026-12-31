//! 图像适配使用连续内存和显式位深。批量运算不经 Python 标量循环。
use crate::sdk::err;
use bytemuck::Pod;
use docvortex::{
    image::*,
    schema::{invalid, Result},
};
use pyo3::{exceptions::PyValueError, prelude::*, types::PyBytes};
type Output = (Vec<u8>, Vec<usize>);

/// 输入按本机字节序复制到对齐的 Rust 数组，所有尺寸由 SDK 二次验证。
fn array<T: Pod>(raw: &[u8], dims: [usize; 3]) -> Result<ImageArray<T>> {
    if !raw.len().is_multiple_of(std::mem::size_of::<T>()) {
        return Err(invalid("Invalid array length"));
    }
    ImageArray::new(dims[1], dims[0], dims[2], bytemuck::pod_collect_to_vec(raw))
}
/// 按多通道数组的原始内存布局输出。
fn pack<T: Pod>(a: &ImageArray<T>) -> Output {
    (bytemuck::cast_slice(a.pixels()).to_vec(), a.shape())
}

#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Operation {
    Gray {
        order: ColorOrder,
    },
    Resize {
        size: Option<[usize; 2]>,
        interpolation: Interpolation,
        scale: Option<[f64; 2]>,
    },
    Warp {
        matrix: Vec<[f64; 3]>,
        size: [usize; 2],
        interpolation: WarpInterpolation,
        border: Border,
        value: f32,
    },
    Crop {
        bbox: [f64; 4],
    },
    Rotate {
        angle: i32,
    },
    Contrast {
        order: ColorOrder,
    },
    Uri {
        bbox: [f64; 4],
        angle: i32,
        webp: bool,
    },
    Morph {
        kernel: [usize; 2],
        operation: Morphology,
    },
}
/// 对所有数值类型复用相同的裁剪、抽样、通道和编码流程。
fn compute<T: Sample>(raw: &[u8], dims: [usize; 3], op: Operation) -> Result<Output> {
    let a = array::<T>(raw, dims)?;
    Ok(match op {
        Operation::Gray { order } => pack(&gray_image(&a, order)?),
        Operation::Resize {
            size,
            interpolation,
            scale,
        } => pack(&resize_image(&a, size, interpolation, scale)?),
        Operation::Warp {
            matrix,
            size,
            interpolation,
            border,
            value,
        } => match matrix.as_slice() {
            [u, v] => pack(&warp_image(
                &a,
                [*u, *v],
                size,
                interpolation,
                border,
                value,
            )?),
            [u, v, w] => pack(&warp_image(
                &a,
                [*u, *v, *w],
                size,
                interpolation,
                border,
                value,
            )?),
            _ => return Err(invalid("Expected 2x3 or 3x3 matrix")),
        },
        Operation::Rotate { angle } => pack(rotate_image_to_upright(&a, angle)?.as_ref()),
        Operation::Crop { bbox } => pack(&crop_pil_image(bbox, &a)?),
        Operation::Contrast { order } => (
            calculate_contrast(&a, order)?.to_ne_bytes().to_vec(),
            vec![],
        ),
        Operation::Uri { bbox, angle, webp } => {
            let result = if webp {
                encode_crop_as_webp_data_uri(&a, bbox, angle)
            } else {
                encode_crop_as_jpeg_data_uri(&a, bbox, angle)
            }?;
            (result.into_bytes(), vec![])
        }
        Operation::Morph { .. } => return Err(invalid("Invalid morphology dispatch")),
    })
}

/// 在无 GIL 区域处理任意支持的像素位深及形态学运算。
#[pyfunction]
fn pixels(
    py: Python<'_>,
    raw: &[u8],
    dims: [usize; 3],
    dtype: &str,
    params: &str,
) -> PyResult<Output> {
    let op = crate::sdk::decode(params)?;
    py.detach(move || {
        if let Operation::Morph { kernel, operation } = op {
            macro_rules! morph {
                ($t:ty) => {
                    Ok(pack(&morphology(
                        &array::<$t>(raw, dims)?,
                        kernel,
                        operation,
                    )?))
                };
            }
            match dtype {
                "uint8" => morph!(u8),
                "uint16" => morph!(u16),
                "uint32" => morph!(u32),
                "uint64" => morph!(u64),
                "int8" => morph!(i8),
                "int16" => morph!(i16),
                "int32" => morph!(i32),
                "int64" => morph!(i64),
                "float16" => morph!(half::f16),
                "float32" => morph!(f32),
                "float64" => morph!(f64),
                _ => Err(invalid("Unsupported morphology dtype")),
            }
        } else {
            match dtype {
                "uint8" => compute::<u8>(raw, dims, op),
                "uint16" => compute::<u16>(raw, dims, op),
                "float32" => compute::<f32>(raw, dims, op),
                _ => Err(invalid("Unsupported image dtype")),
            }
        }
    })
    .map_err(err)
}

/// 保留解码实际位深，输入无法识别时返回 None。
#[pyfunction]
fn decode_pixels(
    py: Python<'_>,
    data: &[u8],
    color: bool,
    orient: bool,
) -> Option<(&'static str, Output)> {
    py.detach(|| {
        Some(match decode_image(data, color, orient)? {
            DecodedImage::Bool(im) => (
                "bool",
                (im.pixels().iter().map(|&v| v as u8).collect(), im.shape()),
            ),
            DecodedImage::U8(im) => ("uint8", pack(&im)),
            DecodedImage::U16(im) => ("uint16", pack(&im)),
            DecodedImage::F32(im) => ("float32", pack(&im)),
        })
    })
}

/// 在独立内存中执行格式转换，不保留输入句柄。
#[pyfunction]
fn transcode(py: Python<'_>, data: &[u8], fmt: &str) -> PyResult<(Vec<u8>, u32, u32)> {
    let result = py
        .detach(|| transcode_image(data, fmt.parse()?))
        .map_err(err)?;
    Ok((result.data, result.width, result.height))
}

/// 保留轮廓坐标精度与点序，在宿主层恢复数组形状。
#[pyfunction]
fn point_op<'py>(
    py: Python<'py>,
    raw: &[u8],
    dtype: &str,
    op: &str,
    epsilon: f64,
    closed: bool,
    matrix: Option<Affine>,
) -> PyResult<Bound<'py, PyAny>> {
    /// 分派整数和浮点轮廓，变换后的点保持原有坐标类型。
    fn apply<'py, T: Coordinate + Pod>(
        py: Python<'py>,
        raw: &[u8],
        op: &str,
        epsilon: f64,
        closed: bool,
        matrix: Option<Affine>,
    ) -> PyResult<Bound<'py, PyAny>>
    where
        [T; 2]: Pod,
    {
        if !raw.len().is_multiple_of(std::mem::size_of::<[T; 2]>()) {
            return Err(PyValueError::new_err("Invalid contour"));
        }
        let p = bytemuck::pod_collect_to_vec::<u8, [T; 2]>(raw);
        match op {
            "rectangle" => Ok(minimum_rectangle(&p)
                .map_err(err)?
                .into_pyobject(py)?
                .into_any()),
            "area" => Ok(contour_area(&p).into_pyobject(py)?.into_any()),
            "length" => Ok(contour_length(&p, closed).into_pyobject(py)?.into_any()),
            _ => {
                let q = if let Some(m) = matrix {
                    transform_points(&p, m)
                } else {
                    simplify_contour(&p, epsilon, closed).map_err(err)?
                };
                Ok(PyBytes::new(py, bytemuck::cast_slice(&q)).into_any())
            }
        }
    }
    match dtype {
        "int32" => apply::<i32>(py, raw, op, epsilon, closed, matrix),
        "float32" => apply::<f32>(py, raw, op, epsilon, closed, matrix),
        "float64" => apply::<f64>(py, raw, op, epsilon, closed, matrix),
        _ => Err(PyValueError::new_err("Invalid point dtype")),
    }
}

/// 对二值面执行轮廓跟踪。
#[pyfunction]
fn contours(
    py: Python<'_>,
    data: &[u8],
    dims: [usize; 3],
    external: bool,
) -> PyResult<Vec<Vec<u8>>> {
    let out = py
        .detach(|| trace_contours(&array::<u8>(data, dims)?, external))
        .map_err(err)?;
    Ok(out
        .iter()
        .map(|c| bytemuck::cast_slice(c).to_vec())
        .collect())
}

/// 返回连通分量、标签面和包括背景在内的统计表。
#[pyfunction]
fn components(py: Python<'_>, data: &[u8], dims: [usize; 3]) -> PyResult<(usize, Output, Vec<u8>)> {
    let (n, img, stats) = py
        .detach(|| label_components(&array::<u8>(data, dims)?))
        .map_err(err)?;
    Ok((n, pack(&img), bytemuck::cast_slice(&stats).to_vec()))
}

/// 批量绘制线段，不修改输入数组。
#[pyfunction]
fn lines(
    py: Python<'_>,
    data: &[u8],
    dims: [usize; 3],
    lines: Vec<[i32; 4]>,
    value: u8,
    width: usize,
    aa: bool,
) -> PyResult<Output> {
    py.detach(|| draw_lines(&array(data, dims)?, &lines, value, width, aa))
        .map(|a| pack(&a))
        .map_err(err)
}

/// 按目标形状和点集绘制多边形。
#[pyfunction]
fn polygons(shape: [usize; 2], polygons: Vec<Vec<[i32; 2]>>, value: u8) -> PyResult<Output> {
    rasterize_polygons(shape, &polygons, value)
        .map(|a| pack(&a))
        .map_err(err)
}

/// 从三组点构造仿射矩阵。
#[pyfunction]
fn affine(src: [[f32; 2]; 3], dst: [[f32; 2]; 3]) -> PyResult<Affine> {
    affine_matrix(src, dst).map_err(err)
}
/// 从四组点构造投影矩阵。
#[pyfunction]
fn perspective(src: [[f32; 2]; 4], dst: [[f32; 2]; 4]) -> PyResult<Perspective> {
    perspective_matrix(src, dst).map_err(err)
}
/// 返回二维旋转矩阵。
#[pyfunction]
fn rotation(center: [f32; 2], angle: f64, scale: f64) -> Affine {
    rotation_matrix(center, angle, scale)
}
/// 返回旋转矩形的四个顶点。
#[pyfunction]
fn corners(rectangle: Rectangle) -> [[f32; 2]; 4] {
    rectangle_corners(rectangle)
}

/// 一次性注册数值图像和素材接口。
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    macro_rules! add {($($name:ident),*)=>{$(m.add_function(wrap_pyfunction!($name,m)?)?;)*}}
    add!(
        pil_image,
        parse_data_uri,
        check_payload,
        image_reference,
        svg_fallback,
        pdf_crop,
        pixels,
        decode_pixels,
        transcode,
        point_op,
        contours,
        components,
        lines,
        polygons,
        affine,
        perspective,
        rotation,
        corners
    );
    Ok(())
}

/// 将 PIL 或 NumPy 提供的像素转给 PDF 裁图入口，返回相同的回投记录。
#[pyfunction]
#[pyo3(signature=(data,dims,bbox,scale,padding,clip))]
fn pdf_crop(
    data: &[u8],
    dims: [usize; 3],
    bbox: [f64; 4],
    scale: f64,
    padding: Option<[usize; 2]>,
    clip: bool,
) -> PyResult<(Output, Vec<i64>)> {
    use docvortex::pdf::images;
    let img = array(data, dims).map_err(err)?;
    if let Some(pad) = padding {
        let (a, meta) = images::crop_img(bbox, &img, pad).map_err(err)?;
        Ok((pack(&a), meta.to_vec()))
    } else {
        let op = if clip {
            images::get_crop_np_img
        } else {
            images::get_crop_img
        };
        Ok((pack(&op(bbox, &img, scale).map_err(err)?), vec![]))
    }
}

/// 直接接收 Pillow 的连续像素，按调用方指定的坐标裁切或编码。
#[pyfunction]
fn pil_image(
    py: Python<'_>,
    data: &[u8],
    dims: [usize; 3],
    fmt: &str,
    bbox: Option<[f64; 4]>,
) -> PyResult<(Vec<u8>, usize, usize)> {
    py.detach(|| {
        let img = array(data, dims)?;
        if let Some(bbox) = bbox {
            let crop = crop_pil_image(bbox, &img)?;
            let (w, h) = (crop.width(), crop.height());
            Ok((crop.into_pixels(), w, h))
        } else {
            let out = encode_image(&img, fmt.parse()?)?;
            Ok((out.data, out.width as usize, out.height as usize))
        }
    })
    .map_err(err)
}

/// 提取严格校验后的图片及真实后缀。
#[pyfunction]
fn parse_data_uri(uri: &str) -> PyResult<(Vec<u8>, String)> {
    docvortex::assets::parse_image_data_uri_strict(uri).map_err(err)
}

/// 原生协议负责核对签名与扩展名。
#[pyfunction]
fn check_payload(data: &[u8], extension: &str) -> PyResult<()> {
    docvortex::assets::validate_image_payload(data, extension).map_err(err)
}

/// 旁文件和远程链接使用 SDK 各自的协议检查。
#[pyfunction]
fn image_reference(value: &str, remote: bool) -> PyResult<String> {
    if remote {
        docvortex::schema::validate_remote_image_url(value)
            .map(str::to_owned)
            .map_err(err)
    } else {
        docvortex::assets::validate_image_sidecar_path(value).map_err(err)
    }
}

/// 获取受限 SVG 中经过校验的回退图。
#[pyfunction]
fn svg_fallback(data: &[u8]) -> PyResult<(Vec<u8>, u32, u32)> {
    docvortex::assets::extract_generated_svg_fallback(data).map_err(err)
}
