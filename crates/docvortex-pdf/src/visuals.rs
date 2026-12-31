//! 视觉块去重、旋转与按窗口裁图。只把所需几何传给隔离进程，原始模型保留在调用端。
use super::*;
use docvortex_common::geometry::{self as geo, Space};
use docvortex_image::{ImageArray, encode_crop_as_webp_data_uri};
use docvortex_schema::RawBlock;
use images::{PageImageData, RenderedPage};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use session::{RenderBackend, get_pdf_render_backend, with_session};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CropSpec {
    pub index: usize,
    pub bbox: Option<Box4>,
    pub angle: i32,
    pub kind: String,
}
pub type CropResult = (usize, String);
/// 保留能转换成有限实数的模型坐标。
fn numeric(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_bool().map(f64::from))
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|x| x.is_finite())
}
/// 仅接受四个坐标，避免将多边形隐式解释为矩形框。
fn bbox(block: &RawBlock) -> Option<Box4> {
    let [x, y, r, b] = block.get("bbox")?.as_array()?.as_slice() else {
        return None;
    };
    Some([numeric(x)?, numeric(y)?, numeric(r)?, numeric(b)?])
}
/// 按候选块自身面积的覆盖率折叠图片内文字，外层图像互相重叠时均保留。
pub fn collapse_image_blocks(page: &mut Vec<RawBlock>, threshold: f64) {
    if !page
        .iter()
        .any(|b| b.get("type").and_then(Value::as_str) == Some("image_block"))
    {
        return;
    }
    let regions: Vec<_> = page
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("image_block"))
        .filter_map(|b| geo::normalize_bbox(bbox(b)))
        .collect();
    page.retain_mut(|block| {
        if block.get("type").and_then(Value::as_str) == Some("image_block") {
            block.insert("type".into(), Value::from("image"));
            return true;
        }
        geo::normalize_bbox(bbox(block)).is_none_or(|b| {
            !regions
                .iter()
                .any(|&r| geo::calculate_overlap_area_in_bbox1_area_ratio(b, r) >= threshold)
        })
    })
}
/// 跳过已有原生资产的视觉块，按折叠后的真实索引保留回写位置。
pub fn prepare_page_visual_blocks(page: &mut Vec<RawBlock>) -> Vec<CropSpec> {
    collapse_image_blocks(page, 0.8);
    page.iter()
        .enumerate()
        .filter_map(|(index, b)| {
            let kind = b.get("type")?.as_str()?;
            if !matches!(kind, "image" | "chart" | "table" | "equation") {
                return None;
            }
            let native = b.get("_native_image_ready").and_then(Value::as_bool) == Some(true)
                || b.get("_pdf_structure")
                    .and_then(|v| v.get("image_ready"))
                    .and_then(Value::as_bool)
                    == Some(true);
            if native
                && b.get("image_base64")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
            {
                return None;
            }
            let angle =
                geo::normalize_quarter_turn_angle(b.get("angle").and_then(numeric).unwrap_or(0.));
            Some(CropSpec {
                index,
                bbox: bbox(b),
                angle,
                kind: kind.to_owned(),
            })
        })
        .collect()
}
/// 全部坐标均在单位空间内时按实际渲染尺寸换算，否则沿用像素坐标。
fn pixel_bbox(b: Option<Box4>, size: [usize; 2]) -> Option<Box4> {
    let b = b?;
    let from = if b.iter().all(|x| (0.0..=1.0).contains(x)) {
        Space::Unit
    } else {
        Space::Pixel
    };
    geo::convert_bbox(
        Some(b),
        from,
        Space::Pixel,
        size.map(|s| s as f64),
        1.,
        false,
    )
}
/// 只在裁图失败时保留原框的标量类型，不能用已裁剪或转成浮点数的坐标代替。
fn bbox_label(value: Option<&Value>) -> String {
    let scalar = |v: &Value| match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(text) => docvortex_common::unicode::repr(text),
        _ => docvortex_schema::json_string(v, None).unwrap_or_else(|_| v.to_string()),
    };
    match value {
        None => "None".into(),
        Some(Value::Array(values)) => format!(
            "[{}]",
            values.iter().map(scalar).collect::<Vec<_>>().join(", ")
        ),
        Some(Value::String(value)) => value.clone(),
        Some(v) => scalar(v),
    }
}

/// 保留几何、空裁片和编码异常的区别，原文档及其模型不传入工作进程。
#[derive(Debug, Serialize, Deserialize)]
pub(crate) enum CropFailure {
    Geometry,
    Empty,
    Encoding(String),
}

impl CropFailure {
    /// 已有页图和旧分片后端保留原输入，按生成失败的契约报告。
    pub(crate) fn page_error(
        &self,
        page: usize,
        spec: &CropSpec,
        block: &RawBlock,
    ) -> DocumentError {
        let reason = match self {
            Self::Geometry => "invalid bbox",
            Self::Empty => "empty crop or WebP encoding failure",
            Self::Encoding(message) => message,
        };
        let bbox = bbox_label(block.get("bbox"));
        invalid(format!(
            "PDF visual asset generation failed: page={page}, block={}, type={}, bbox={bbox}, error={reason}",
            spec.index, spec.kind
        ))
    }

    /// 会话后端先在独立位图上检查几何，越界空框也属于无效几何。
    pub(crate) fn session_message(&self, page: usize, index: usize) -> String {
        let (stage, reason) = match self {
            Self::Geometry | Self::Empty => ("geometry invalid", "invalid bbox"),
            Self::Encoding(message) => ("encoding failed", message.as_str()),
        };
        format!(
            "PDF render worker ValueError: PDF visual asset {stage}: page={page}, block={index}, error={reason}"
        )
    }
}

/// 两种入口共享同一套坐标换算、旋转和 WebP 写出逻辑。
pub(crate) fn render_crop(
    img: &ImageArray,
    spec: &CropSpec,
) -> std::result::Result<CropResult, CropFailure> {
    let bounds = pixel_bbox(spec.bbox, img.size()).ok_or(CropFailure::Geometry)?;
    let payload = encode_crop_as_webp_data_uri(img, bounds, spec.angle)
        .map_err(|e| CropFailure::Encoding(e.message))?;
    if payload.is_empty() {
        return Err(CropFailure::Empty);
    }
    Ok((spec.index, payload))
}

/// 缺失任何裁片时报告原始页号，避免跨页错挂图片。
fn attach(
    page: usize,
    blocks: &mut [RawBlock],
    specs: &[CropSpec],
    values: Vec<CropResult>,
) -> Result<()> {
    let mut results: std::collections::HashMap<_, _> = values.into_iter().collect();
    for spec in specs {
        let index = spec.index;
        let value = results
            .remove(&index)
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                invalid(format!(
                    "PDF visual asset missing: page={page}, block={index}, type={}",
                    spec.kind
                ))
            })?;
        blocks[index].insert("image_base64".into(), Value::String(value));
    }
    Ok(())
}
/// 以调用方已有的页面像素回填视觉资产。
pub fn attach_visual_block_images(
    model: &mut [Vec<RawBlock>],
    images: &[RenderedPage],
    start: usize,
) -> Result<()> {
    if model.len() != images.len() {
        return Err(invalid(format!(
            "Hybrid visual crop page count mismatch: model_list={}, images={}",
            model.len(),
            images.len()
        )));
    }
    for (offset, (page, img)) in model.iter_mut().zip(images).enumerate() {
        let specs = prepare_page_visual_blocks(page);
        if specs.is_empty() {
            continue;
        }
        attach_prepared_visual_page(page, &specs, img, start + offset)?;
    }
    Ok(())
}
/// 只为包含待裁剪区域的页面接收像素。调用者须先通过 prepare_page_visual_blocks 建立对应计划。
pub fn attach_prepared_visual_page(
    page: &mut [RawBlock],
    specs: &[CropSpec],
    img: &RenderedPage,
    index: usize,
) -> Result<()> {
    let PageImageData::Pixels(pixels) = &img.data else {
        return Err(invalid(format!(
            "PDF visual asset page image missing: page={index}, blocks={:?}",
            specs.iter().map(|s| s.index).collect::<Vec<_>>()
        )));
    };
    // 灰度和带透明通道的灰度页只转换一次，按原页图入口忽略透明度。RGB 与 RGBA 直接裁剪。
    let rgb;
    let pixels = if matches!(pixels.channels(), 1 | 2) {
        let data = pixels
            .pixels()
            .chunks_exact(pixels.channels())
            .flat_map(|v| [v[0]; 3])
            .collect();
        rgb = ImageArray::from_crop(pixels.width(), pixels.height(), 3, data)?;
        &rgb
    } else {
        pixels
    };
    // 与调用方提供的可变模型同步，后续块失败时已生成的裁片仍可用。
    for spec in specs {
        let block = page
            .get_mut(spec.index)
            .ok_or_else(|| invalid("Visual crop index out of range"))?;
        let (_, payload) =
            render_crop(pixels, spec).map_err(|e| e.page_error(index, spec, block))?;
        block.insert("image_base64".into(), Value::String(payload));
    }
    Ok(())
}
/// 合并连续且同窗口的视觉页，每批估算不超过 32 MiB，单独的超大页仍可渲染。
pub fn visual_page_ranges(sizes: &[Option<u64>], window: usize) -> Result<Vec<(usize, usize)>> {
    if window == 0 {
        return Err(invalid("window_size must be a positive integer"));
    }
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut bytes = 0u64;
    for (index, &size) in sizes.iter().enumerate() {
        let Some(n) = size else { continue };
        if let Some((first, last)) = ranges.last_mut()
            && *last + 1 == index
            && *first / window == index / window
            && bytes.saturating_add(n) <= 32 * 1024 * 1024
        {
            *last = index;
            bytes += n;
        } else {
            ranges.push((index, index));
            bytes = n;
        }
    }
    Ok(ranges)
}
/// 已折叠模型的块索引、闭区间和生成预算时采用的栅格参数。
pub struct VisualPlan {
    pub specs: Vec<Vec<CropSpec>>,
    pub ranges: Vec<(usize, usize)>,
    pub raster: RasterOptions,
}

/// 共享文档上的视觉页计划，空模型不触发渲染后端探测。
pub fn plan_visual_pages(
    doc: &PdfDocument,
    model: &mut [Vec<RawBlock>],
    window_size: usize,
) -> Result<VisualPlan> {
    if window_size == 0 {
        return Err(invalid("window_size must be a positive integer"));
    }
    if model.len() != doc.page_count() {
        return Err(invalid(format!(
            "PDF visual crop page count mismatch: model_list={}, document={}",
            model.len(),
            doc.page_count()
        )));
    }
    let specs: Vec<_> = model.iter_mut().map(prepare_page_visual_blocks).collect();
    let raster = RasterOptions::default().resolved();
    let mut sizes = vec![None; specs.len()];
    for (i, page) in specs.iter().enumerate() {
        if !page.is_empty() {
            sizes[i] = Some(raster::estimate_page_image_bytes(
                doc.page_size(i).map_err(read_error)?,
                raster,
            ))
        }
    }
    let ranges = visual_page_ranges(&sizes, window_size)?;
    Ok(VisualPlan {
        specs,
        ranges,
        raster,
    })
}

/// 为没有显式会话的宿主按后端配置渲染一批已规划裁片。
pub fn load_visual_crops(
    data: &[u8],
    request: RenderRequest,
    options: SessionOptions,
    specs: &[Vec<CropSpec>],
) -> Result<Vec<Vec<CropResult>>> {
    with_session(data, options, None, |s| s.render_crops(request, specs))
}

/// 只为包含尚未就绪的视觉块的页申请工作进程，空模型不触发后端或运行库探测。
pub fn attach_visual_block_images_from_pdf(
    doc: &PdfDocument,
    model: &mut [Vec<RawBlock>],
    window_size: usize,
    options: SessionOptions,
    session: Option<&PdfRenderSession>,
) -> Result<()> {
    let VisualPlan {
        specs,
        ranges,
        raster,
    } = plan_visual_pages(doc, model, window_size)?;
    if ranges.is_empty() {
        return Ok(());
    }
    let session = if session.is_none() && get_pdf_render_backend()? == RenderBackend::Session {
        Some(doc.get_render_session(options)?)
    } else {
        session
    };
    for (a, b) in ranges {
        let req = RenderRequest {
            start_page_id: a,
            end_page_id: b,
            raster,
            timeout: options.timeout,
            ..Default::default()
        };
        let results = with_session(doc.bytes(), options, session, |s| {
            s.render_crops_with_model(req, &specs[a..=b], Some(&model[a..=b]))
        })?;
        if results.len() != b - a + 1 {
            return Err(invalid("PDF visual crop page count mismatch"));
        }
        for (i, values) in (a..=b).zip(results) {
            attach(i, &mut model[i], &specs[i], values)?
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// 构建由调用者持有的页图，灰度、RGB 和透明通道使用可直接比对的相同明度。
    fn page(channels: usize) -> RenderedPage {
        let mut data = Vec::new();
        for value in 0..16_u8 {
            let sample = value * 13;
            if channels <= 2 {
                data.push(sample)
            } else {
                data.extend_from_slice(&[sample; 3])
            }
            if channels.is_multiple_of(2) {
                data.push(value)
            }
        }
        RenderedPage {
            scale: 1.,
            data: PageImageData::Pixels(ImageArray::new(4, 4, channels, data).unwrap()),
        }
    }

    /// 后续裁片出错不会撤销同一页中已经写回的图，也不会把异常输入替换成归一化框。
    #[test]
    fn invalid_crop_preserves_original_bounds_and_earlier_images() {
        let mut model: Vec<Vec<RawBlock>> = serde_json::from_value(json!([[
            {"type":"text"},
            {"type":"image","bbox":[0,0,1,1]},
            {"type":"table","bbox":[0,"wrong",null,1]},
            {"type":"chart","bbox":[0,0,1,1]}
        ]]))
        .unwrap();
        let failure = attach_visual_block_images(&mut model, &[page(3)], 4).unwrap_err();
        assert_eq!(
            failure.message,
            "PDF visual asset generation failed: page=4, block=2, type=table, bbox=[0, 'wrong', None, 1], error=invalid bbox"
        );
        assert!(
            model[0][1]["image_base64"]
                .as_str()
                .unwrap()
                .starts_with("data:image/webp;base64,")
        );
        assert!(
            model[0][2..]
                .iter()
                .all(|b| !b.contains_key("image_base64"))
        );
    }

    /// 既有页面像素入口先忽略透明度再把明度投影为 RGB，四种输入产生相同裁片。
    #[test]
    fn grayscale_matches_color_with_or_without_alpha() {
        let images = [1, 2, 3, 4].map(page);
        let blocks: Vec<RawBlock> = serde_json::from_value(json!([
            {"type":"chart","bbox":[0,0,1,1],"angle":90}
        ]))
        .unwrap();
        let mut model = vec![blocks; images.len()];
        attach_visual_block_images(&mut model, &images, 0).unwrap();
        for row in &model[1..] {
            assert_eq!(model[0], *row)
        }
    }
}
