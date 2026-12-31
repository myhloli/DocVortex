//! 保持分析像素、输出像素和原页视觉点坐标三个空间各自的取整规则。
use super::*;
use docvortex_common::image_encoding::png8_profile;
use protection::{Protection, Ranges};
pub const VECTOR: &str = "pdf-vector-pagination-v1";
pub const RASTER: &str = "pdf-raster-pagination-v1";
pub const EXCEEDED: &str = "PDF raster exceeds max_source_pixels";

#[derive(Clone, Copy, Debug)]
pub struct Grid {
    pub scale: f64,
    pub w: usize,
    pub h: usize,
}

impl Grid {
    /// 确定分析网格并在分配前剔除无效尺寸。
    pub fn new([width, height]: Size, scale: f64) -> Self {
        Self {
            scale,
            w: (width * scale).ceil() as usize,
            h: (height * scale).ceil() as usize,
        }
    }
    /// 整页分析受内存上限约束，分片渲染仅先检查坐标的可表示性。
    pub fn page(
        size: Size,
        o: ImagePaginationOptions,
        max_width: usize,
        budget: Option<usize>,
    ) -> Result<Self> {
        let scale = (o.dpi.get() / 72.).min(max_width as f64 / size[0]);
        if size.into_iter().any(|n| !(n * scale).is_finite()) {
            return Err(limit("PDF raster dimensions overflow"));
        }
        let g = Self::new(size, scale);
        if g.w.max(g.h) > i32::MAX as usize || budget.is_some_and(|n| g.w.saturating_mul(g.h) > n) {
            return Err(limit(EXCEEDED));
        }
        Ok(g)
    }
    /// 以每条带两行重叠消除接缝，最后只复制正文像素。
    pub fn render(self, page: &PdfPage<'_>, slice: Option<(Size, f64)>) -> Result<Vec<u8>> {
        let (w, h) = (self.w, self.h);
        let size = [w as u32, h as u32];
        let mut pixels = Vec::new();
        pixels
            .try_reserve_exact(w.saturating_mul(h).saturating_mul(3))
            .map_err(|_| limit(EXCEEDED))?;
        for start in (0..h).step_by(4096) {
            let stop = h.min(start + 4096);
            let a = start.saturating_sub(2);
            let b = h.min(stop + 2);
            let strip = match slice {
                None => {
                    page.render_region(size, [0, a as u32, w as u32, (b - a) as u32])
                        .map_err(read_error)?
                        .data
                }
                Some((interval, height)) => page
                    .render_slice_strip(size, interval, height, [a as u32, b as u32])
                    .map_err(read_error)?,
            };
            if strip.len() != (b - a) * w * 3 {
                return Err(invalid("PDF raster geometry differs from preflight"));
            }
            pixels.extend_from_slice(&strip[(start - a) * w * 3..(stop - a) * w * 3]);
        }
        Ok(pixels)
    }
}
pub struct Planned {
    pub plan: ImagePaginationPlan,
    pub protected: Ranges,
    pub source: Option<Vec<u8>>,
    pub payload: Option<Vec<u8>>,
}
/// PDF 矢量分析只记录计划，整页渲染同时保留可按图像协议重放的无损 PNG。
pub fn analyze(
    page: &Candidate<'_>,
    g: Grid,
    o: ImagePaginationOptions,
    version: Option<&str>,
) -> Result<Planned> {
    #[cfg(feature = "validation")]
    if page.l.broken {
        return Err(invalid("\x27char_idx\x27"));
    }
    let upper = page.size[0] * o.target_aspect_ratio.get() * 1.5;
    let Protection { hard, padded } =
        protection::collect(page.doc, page.index, g, upper, page.l.native)?;
    let rgb = g.render(&page.doc.page(page.index).map_err(read_error)?, None)?;
    let source = if version.is_none() {
        Some(
            png8_profile(&rgb, g.w as u32, g.h as u32, 3, None)
                .ok_or_else(|| invalid("Failed to encode PNG"))?,
        )
    } else {
        None
    };
    let mut ctx = PlanningContext::new(
        o,
        source
            .as_deref()
            .map(digest)
            .unwrap_or_else(|| page.identity.into()),
    );
    if let Some(v) = version {
        ctx.algorithm_version = v
    } else if !hard.is_empty() {
        ctx.algorithm_version = "pdf-pagination-v2"
    }
    ctx.protected_ranges = &hard;
    ctx.stage_guards = (&padded, &[]);
    let plan = plan_rgb_array(&rgb, g.w, g.h, ctx)?;
    let payload = if source.is_some() && plan.page_count() > 1 {
        Some(native::write_rgb(&rgb, &plan)?)
    } else {
        None
    };
    Ok(Planned {
        plan,
        source,
        payload,
        protected: hard,
    })
}
/// 中间切点按缩放还原，尾端直接使用物理页面的精确高度。
pub fn points(plan: &ImagePaginationPlan, height: f64, scale: f64) -> Vec<f64> {
    std::iter::once(0.)
        .chain(
            plan.cuts[1..plan.cuts.len() - 1]
                .iter()
                .map(|c| *c as f64 / scale),
        )
        .chain([height])
        .collect()
}
/// 确认每块原始拼接页都能独立渲染，再确定记录接缝的虚拟网格。
pub fn stitched(page: &Candidate<'_>, cuts: &[f64]) -> Result<Option<ImagePaginationPlan>> {
    let o = page.o.pagination;
    let [w, h] = page.render_size;
    let output = o.dpi.get() / 72.;
    let width = (w * output).ceil() as usize;
    let budget = page.budget();
    for pair in cuts.windows(2) {
        let height = ((pair[1] - pair[0]) * output).ceil() as usize;
        if width.saturating_mul(height) > budget
            || o.max_page_height_px.is_some_and(|cap| height > cap)
        {
            return Ok(None);
        }
    }
    let mut scale = output.min(page.o.render_max_width.min(768) as f64 / w);
    let mut grid = Grid::new(page.render_size, scale);
    if grid.w.saturating_mul(grid.h) > budget {
        let cols = ((budget as f64 * (w / h)).sqrt().floor() as usize).max(64);
        scale = scale.min(cols as f64 / w).min((budget / cols) as f64 / h);
        grid = Grid::new(page.render_size, scale);
        if grid.w.saturating_mul(grid.h) > budget {
            scale = scale.next_down();
            grid = Grid::new(page.render_size, scale);
        }
        if grid.w < 64 || grid.h < cuts.len() {
            return Ok(None);
        }
    }
    let boundaries: Vec<usize> = std::iter::once(0)
        .chain(
            cuts[1..cuts.len() - 1]
                .iter()
                .map(|p| (p * scale).round_ties_even() as usize),
        )
        .chain([grid.h])
        .collect();
    let options = ImagePaginationOptions {
        encoding: Encoding::Lossless,
        ..o
    }
    .at_scale(scale, output)?;
    if boundaries
        .windows(2)
        .any(|p| p[0] >= p[1] || options.max_page_height_px.is_some_and(|n| p[1] - p[0] > n))
    {
        return Ok(None);
    }
    native::stitched(page.identity, grid.w, grid.h, boundaries, options).map(Some)
}
