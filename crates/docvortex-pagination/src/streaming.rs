//! 重叠滑窗分析，达到保留区之前提交整页。扩窗保留上次像素，但可用搜索边数不会回滚。
use super::*;
use docvortex_core::image_partition::{PartitionPlan, plan_rgb_protected};
use pdf::Writer;
use png_reader::{Info, Reader};
const REGION: &str = "Single unpartitionable region exceeds streaming band pixel budget";

/// 与内核相同的目标页高及上下界，用于整图汇总和规划带宽。
fn bounds(w: usize, o: &ImagePaginationOptions) -> Result<[usize; 3]> {
    let raw = w as f64 * o.target_aspect_ratio.get();
    if !raw.is_finite() || raw > (u64::MAX as f64) / 4. {
        return Err(invalid("target height overflow"));
    }
    let mut target = ((raw + 0.5).floor() as usize).max(1);
    let mut high = target * 3 / 2;
    if let Some(cap) = o.max_page_height_px
        && cap < high
    {
        high = cap;
        target = target.min((high * 5 / 6).max(1));
    }
    Ok([target, high.min((target * 3 / 5).max(1)), high])
}
/// 在内存行数、缩小分析像素和至少两个页面之间确定窗口与跨窗留白。
fn band(p: &Info<'_>, o: &ImagePaginationOptions, l: &Limits) -> Result<(usize, usize)> {
    if l.forced {
        return Ok((128, 64));
    }
    let [target, _, upper] = bounds(p.w, o)?;
    let div = p.w.div_ceil(768);
    let aw = p.w.div_ceil(div);
    let analysis = (o.max_analysis_pixels / aw).max(1).saturating_mul(div);
    let max = upper.max(target);
    let rows = p.h.min(l.memory.min(36_000_000) / p.w).min(
        (max.saturating_mul(6))
            .max(12000)
            .min(analysis)
            .max(upper * 2 + 1)
            .max(256),
    );
    if rows == 0 {
        return Err(limit(REGION));
    }
    Ok((rows, (rows / 2).min(2 * max)))
}
/// 独页 PNG 串行压缩，不为全图创建连续 RGB 数组。
fn single(writer: &mut Writer, r: &mut Reader<'_>, p: &Info<'_>) -> Result<()> {
    writer.stream(p.w, p.h, |z| {
        while r.rows < p.h {
            z.write_all(&r.read(p.h)?)
                .map_err(|e| invalid(e.to_string()))?;
        }
        Ok(())
    })
}
/// 只保留全局统计和已确认边界，释放每轮生成的中间组件。
fn stats() -> PartitionPlan {
    PartitionPlan {
        cuts: vec![0],
        analysis_size: [usize::MAX, 0],
        evaluated_edges: 0,
        candidate_count: 0,
        rejected_count: 0,
        component_count: 0,
        tall_regions: vec![],
        short_regions: vec![],
        largest_components: vec![],
        picture_regions: vec![],
        heading_relations: vec![],
        soft_boundaries: vec![],
        table_boundaries: vec![],
    }
}
/// 提交窗口中已经确认的诊断，按整图坐标保存表行与软边界，重叠留白只计算一次高度。
fn merge(
    total: &mut PartitionPlan,
    local: &PartitionPlan,
    origin: usize,
    stop: usize,
    width: usize,
) {
    for &[a, b] in &local.table_boundaries {
        if a > 0 && a <= stop {
            total.table_boundaries.push([a + origin, b + origin])
        }
    }
    for &[a, b] in &local.soft_boundaries {
        let pos = local.cuts.partition_point(|c| *c <= a);
        if local.cuts.get(pos).is_some_and(|c| *c < b && *c <= stop) {
            total.soft_boundaries.push([a + origin, b + origin])
        }
    }
    let aw = local.analysis_size[0];
    total.analysis_size[0] = total.analysis_size[0].min(aw);
    total.analysis_size[1] += stop.div_ceil(width.div_ceil(aw));
    total.component_count += local.component_count;
    total.candidate_count += local.candidate_count;
    total.rejected_count += local.rejected_count;
}
/// 从带状缓冲写出若干完整页。不得把本轮预算重置为整图预算，重试也计入消耗。
fn partition(
    wr: &mut Writer,
    r: &mut Reader<'_>,
    p: &Info<'_>,
    o: &ImagePaginationOptions,
    l: &Limits,
    encoding: PixelEncoding,
) -> Result<PartitionPlan> {
    let (band, reserve) = band(p, o, l)?;
    let max_rows = l.memory / p.w;
    let mut size = band;
    let stride = p.w * 3;
    let mut rgb = Vec::new();
    let mut total = stats();
    let mut origin = 0;
    while origin < p.h {
        let end = p.h.min(origin + size);
        let needed = (end - origin) * stride;
        rgb.reserve_exact(needed.saturating_sub(rgb.len()));
        while r.rows < end {
            rgb.extend_from_slice(&r.read(end)?);
        }
        let h = r.rows - origin;
        if total.cuts.len() > o.max_pages {
            return Err(limit("resource_limit: output page budget exceeded"));
        }
        let pages = o.max_pages - (total.cuts.len() - 1);
        let mut plan = |cap| {
            let edges = o.max_search_edges.saturating_sub(total.evaluated_edges);
            if edges == 0 {
                return Err(limit("resource_limit: search edge budget exceeded"));
            }
            let found = plan_rgb_protected(
                &rgb,
                p.w,
                h,
                o.target_aspect_ratio.get(),
                o.max_analysis_pixels,
                o.max_candidates,
                edges,
                pages,
                &[],
                cap,
            )
            .map_err(planner::plan_error)?;
            total.evaluated_edges += found.evaluated_edges;
            Ok(found)
        };
        let cap = o.max_page_height_px;
        let mut local = plan(cap)?;
        let mut stop = if r.rows == p.h {
            h
        } else {
            local
                .cuts
                .iter()
                .copied()
                .rev()
                .find(|&c| c < h && c <= h.saturating_sub(reserve))
                .unwrap_or(0)
        };
        if stop == 0 {
            if size < max_rows {
                size = (size * 2).min(max_rows);
                continue;
            }
            if local.cuts.len() <= 2 && h > 64 && cap.is_none_or(|n| n >= h) {
                let target = (p.w as f64 * o.target_aspect_ratio.get()).round_ties_even() as usize;
                local = plan(Some(target.min(h * 3 / 4).max(64)))?;
            }
            if local.cuts.len() <= 2 {
                return Err(limit(REGION));
            }
            stop = local.cuts[local.cuts.len() - 2];
        }
        for cut in local.cuts.windows(2) {
            let (a, b) = (cut[0], cut[1]);
            if b > stop {
                break;
            }
            wr.page(&rgb[a * stride..b * stride], p.w, b - a, encoding, None)?;
            total.cuts.push(origin + b);
        }
        merge(&mut total, &local, origin, stop, p.w);
        origin += stop;
        if stop == h {
            break;
        }
        rgb.copy_within(stop * stride.., 0);
        rgb.truncate((h - stop) * stride);
        size = band;
    }
    let [_, lower, upper] = bounds(p.w, o)?;
    for cut in total.cuts.windows(2) {
        let (a, b) = (cut[0], cut[1]);
        if b - a > upper {
            total.tall_regions.push([a, b])
        }
        if b - a < lower {
            total.short_regions.push([a, b])
        }
    }
    Ok(total)
}
/// 整图和流式入口共用计划协议。源、像素与配置分别哈希。
pub(crate) fn prepare(
    data: &[u8],
    p: Info<'_>,
    options: ImagePaginationOptions,
    intent: &str,
    limits: &Limits,
) -> Result<PreparedImagePdf> {
    let mut r = Reader::new(&p, limits);
    let mut wr = Writer::new(
        options.dpi.get(),
        p.profile.as_deref(),
        intent,
        false,
        false,
    )?;
    let (status, mut diagnostics, cuts, pixel_encoding) = if options.should_paginate(p.w, p.h) {
        let encoding = if options.encoding == Encoding::Jpeg {
            PixelEncoding::SliceJpeg
        } else {
            PixelEncoding::FlateRgb
        };
        let stats = partition(&mut wr, &mut r, &p, &options, limits, encoding)?;
        let (status, notes) = planner::diagnostics(&stats);
        (status, notes, stats.cuts, encoding)
    } else {
        single(&mut wr, &mut r, &p)?;
        (
            PaginationStatus::NotNeeded,
            vec![],
            vec![0, p.h],
            PixelEncoding::FlateRgb,
        )
    };
    if p.profile.is_some() && intent != "/Perceptual" {
        diagnostics.push(PaginationDiagnostic::new(
            "pdf_image_rendering_intent",
            intent,
            None,
        ))
    }
    let plan = ImagePaginationPlan {
        source_sha256: digest(data),
        normalized_sha256: r.finish(),
        width_px: p.w,
        height_px: p.h,
        cuts,
        options,
        status,
        diagnostics,
        source_mode: p.mode.into(),
        source_orientation: 1,
        axis: Axis::Y,
        schema_version: 1,
        algorithm_version: VERSION.into(),
        pixel_encoding,
        normalized_icc_sha256: p.profile.as_deref().map(digest),
        omitted: vec![],
    };
    plan.validate()?;
    Ok(PreparedImagePdf {
        plan,
        pdf_bytes: wr.finish(),
    })
}
/// 严格使用冻结切点读取每一段；兼容早期没有颜色配置声明的计划，不重新规划。
pub(crate) fn replay(
    mut p: Info<'_>,
    plan: &ImagePaginationPlan,
    limits: &Limits,
) -> Result<PreparedImagePdf> {
    if (p.w, p.h) != (plan.width_px, plan.height_px) {
        return Err(invalid(pdf::BAD_GEOMETRY));
    }
    if !matches!(
        plan.pixel_encoding,
        PixelEncoding::FlateRgb | PixelEncoding::SliceJpeg
    ) {
        return Err(invalid("Unsupported streaming PNG encoding"));
    }
    if plan.normalized_icc_sha256.is_none() && plan.omitted.contains(&"encoding") {
        p.profile = None
    }
    if p.profile.as_deref().map(digest) != plan.normalized_icc_sha256 {
        return Err(invalid(pdf::BAD_PROFILE));
    }
    let mut r = Reader::new(&p, limits);
    let mut wr = Writer::new(
        plan.options.dpi.get(),
        p.profile.as_deref(),
        pdf::intent(plan)?,
        false,
        false,
    )?;
    if plan.status == PaginationStatus::NotNeeded && plan.pixel_encoding == PixelEncoding::FlateRgb
    {
        single(&mut wr, &mut r, &p)?;
    } else {
        let tallest = plan
            .cuts
            .windows(2)
            .map(|z| z[1] - z[0])
            .max()
            .unwrap_or_default();
        if tallest * p.w > limits.memory {
            return Err(limit(REGION));
        }
        let mut fragment = Vec::with_capacity(tallest * p.w * 3);
        for cut in plan.cuts.windows(2) {
            fragment.clear();
            while r.rows < cut[1] {
                fragment.extend_from_slice(&r.read(cut[1])?);
            }
            wr.page(&fragment, p.w, cut[1] - cut[0], plan.pixel_encoding, None)?;
        }
    }
    if r.finish() != plan.normalized_sha256 {
        return Err(invalid(pdf::BAD_PIXELS));
    }
    Ok(PreparedImagePdf {
        plan: plan.clone(),
        pdf_bytes: wr.finish(),
    })
}
