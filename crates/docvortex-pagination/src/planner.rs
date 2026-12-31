//! 分页只在归一化 RGB 上规划。页面切点与源数据身份分开，冻结后重放不再进入规划器。
use super::*;
use PaginationDiagnostic as Note;
use docvortex_core::image_partition::{PartitionPlan, plan_rgb_with_guards};

/// 图像和 PDF 共用的规划上下文。保护区间、两级防切区间及图像声明均按调用独立传入。
pub struct PlanningContext<'a> {
    pub options: ImagePaginationOptions,
    pub source_sha256: String,
    pub algorithm_version: &'a str,
    pub protected_ranges: &'a [[usize; 2]],
    pub stage_guards: (&'a [[usize; 2]], &'a [[usize; 2]]),
    pub source_mode: &'a str,
    pub orientation: i32,
    pub profile: Option<&'a [u8]>,
    pub passthrough_jpeg: bool,
    pub legacy: bool,
    pub original_size: Option<[usize; 2]>,
    pub allow_folds: bool,
}
impl<'a> PlanningContext<'a> {
    /// 初始化独立图片上下文，只有独立图片入口决定是否启用横折页。
    pub fn new(options: ImagePaginationOptions, source_sha256: String) -> Self {
        Self {
            options,
            source_sha256,
            algorithm_version: VERSION,
            protected_ranges: &[],
            stage_guards: (&[], &[]),
            source_mode: "RGB",
            orientation: 1,
            profile: None,
            passthrough_jpeg: false,
            legacy: false,
            original_size: None,
            allow_folds: false,
        }
    }
}
/// 将上游计算内核的资源预算分类直接传递给宿主，其他参数错误保持数据错误。
pub(crate) fn plan_error(e: String) -> DocumentError {
    if e.starts_with("resource_limit:") {
        limit(e)
    } else {
        invalid(e)
    }
}
/// 固定六个统计项的键序及间隔，诊断正文也是兼容协议的一部分。
pub(crate) fn summary(plan: &PartitionPlan) -> String {
    format!(
        r#"{{"analysis_height": {}, "analysis_width": {}, "components": {}, "rejected_candidates": {}, "safe_candidates": {}, "search_edges": {}}}"#,
        plan.analysis_size[1],
        plan.analysis_size[0],
        plan.component_count,
        plan.rejected_count,
        plan.candidate_count,
        plan.evaluated_edges
    )
}
/// 保留高区、短区、完整表格边界与低纹理二次切分四类证据。
pub(crate) fn diagnostics(p: &PartitionPlan) -> (PaginationStatus, Vec<Note>) {
    let status = if p.cuts.len() == 2 {
        PaginationStatus::NoSafePartition
    } else if p.tall_regions.is_empty() {
        PaginationStatus::Partitioned
    } else {
        PaginationStatus::PartitionedWithTallRegions
    };
    let mut notes = vec![Note::new("analysis_summary", summary(p), None)];
    for (ranges, code, msg) in [
        (
            &p.tall_regions,
            "tall_region",
            "保留无法在普通页高内安全分开的区域",
        ),
        (
            &p.short_regions,
            "short_region",
            "安全边界限制形成较短页面，需检查内容关系",
        ),
        (
            &p.table_boundaries,
            "table_row_boundary",
            "在原图核验的完整表格横边界顶端分页；边界像素完整归下一页",
        ),
        (
            &p.soft_boundaries,
            "soft_split_in_tall_block",
            "超高区域内部按低纹理横向留白带执行二级安全切分",
        ),
    ] {
        notes.extend(ranges.iter().map(|&r| Note::new(code, msg, Some(r))));
    }
    if p.cuts.len() == 2 {
        notes.push(Note::new(
            "no_safe_partition",
            "未找到能够完整覆盖源图的多页安全方案",
            None,
        ))
    }
    (status, notes)
}
/// 选择纵向切分、横向折页或单页保留，计算原始和归一像素身份并验证全轴覆盖。
pub fn plan_rgb_array(
    rgb: &[u8],
    width: usize,
    height: usize,
    ctx: PlanningContext<'_>,
) -> Result<ImagePaginationPlan> {
    let o = ctx.options;
    o.validate_grid(matches!(
        ctx.algorithm_version,
        "pdf-vector-pagination-v1" | "pdf-raster-pagination-v1"
    ))?;
    if width == 0
        || height == 0
        || width.checked_mul(height).and_then(|n| n.checked_mul(3)) != Some(rgb.len())
    {
        return Err(invalid(
            "expected C-contiguous uint8 RGB buffer matching image dimensions",
        ));
    }
    let [sw, sh] = ctx
        .original_size
        .map(|[w, h]| {
            if matches!(ctx.orientation, 5..=8) {
                [h, w]
            } else {
                [w, h]
            }
        })
        .unwrap_or([width, height]);
    let (mut axis, mut cuts) = (Axis::Y, vec![0, height]);
    let (mut status, mut notes) = (PaginationStatus::NotNeeded, Vec::new());
    if o.should_paginate(sw, sh) {
        let p = plan_rgb_with_guards(
            rgb,
            width,
            height,
            o.target_aspect_ratio.get(),
            o.max_analysis_pixels,
            o.max_candidates,
            o.max_search_edges,
            o.max_pages,
            ctx.protected_ranges,
            o.max_page_height_px,
            ctx.stage_guards,
        )
        .map_err(plan_error)?;
        (status, notes) = diagnostics(&p);
        cuts = p.cuts;
    } else if o.mode == PaginationMode::Auto && width > height {
        if ctx.allow_folds
            && sw as f64 >= 1.8 * sh as f64
            && height >= 300
            && let Some(found) = folds::find(rgb, width, height, &o)
        {
            axis = Axis::X;
            cuts = found;
            status = PaginationStatus::Partitioned;
            notes.push(Note::new(
                "wide_folds",
                "按重复竖向分隔从左至右拆分独立折面",
                None,
            ));
        } else if o.max_page_height_px.is_some_and(|cap| width > cap) {
            notes.push(Note::new(
                "wide_aspect_not_paginated",
                "超宽横图不在纵向分页范围内，保持单页",
                None,
            ));
        }
    }
    if !ctx.protected_ranges.is_empty() {
        notes.push(Note::new(
            "native_protection",
            format!("保护 {} 个原生纵向区间", ctx.protected_ranges.len()),
            None,
        ))
    }
    let pixel_encoding = if ctx.legacy {
        PixelEncoding::LegacyJpeg
    } else if o.encoding == Encoding::Jpeg {
        PixelEncoding::SliceJpeg
    } else if status == PaginationStatus::NotNeeded && ctx.passthrough_jpeg {
        PixelEncoding::PassthroughJpeg
    } else {
        PixelEncoding::FlateRgb
    };
    let plan = ImagePaginationPlan {
        source_sha256: ctx.source_sha256,
        normalized_sha256: digest(rgb),
        width_px: width,
        height_px: height,
        cuts,
        options: o,
        status,
        diagnostics: notes,
        source_mode: ctx.source_mode.to_string(),
        source_orientation: ctx.orientation,
        axis,
        schema_version: if axis == Axis::X { 2 } else { 1 },
        algorithm_version: if axis == Axis::X {
            "image-folds-v1"
        } else {
            ctx.algorithm_version
        }
        .to_string(),
        pixel_encoding,
        normalized_icc_sha256: ctx.profile.map(digest),
        omitted: vec![],
    };
    plan.validate()?;
    Ok(plan)
}
