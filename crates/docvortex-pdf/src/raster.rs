//! 几何放大和页面内容放大分别计算；纯位图不超过源分辨率，复杂小页受实际绘制和像素预算约束。
use super::*;
use docvortex_common::geometry::hypot;
use docvortex_core::{
    extraction::{apply_matrix, mapped_box},
    geometry as geo,
};
use docvortex_image::{ImageArray, ImageArtifact, ImageFormat, crop_pil_image, encode_image};
use raw::{NodeKind, PageNode};
use serde::{Deserialize, Serialize};

pub use raw::clamp_render_scale_to_max_edge;
pub const DEFAULT_PDF_IMAGE_DPI: u32 = DEFAULT_RENDER_DPI;
pub const DEFAULT_MAX_UPSCALE_DPI: u32 = 320;
const SMALL_PAGE_EDGE: u32 = 1600;
/// 读取严格正整数配置；缺失或非法值回到公开默认值。
pub(crate) fn positive_env(key: &str, default: u32) -> u32 {
    std::env::var(key)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .filter(|&i| i > 0)
        .unwrap_or(default)
}
/// 读取批量位图渲染的默认 DPI。
pub fn get_default_pdf_render_dpi() -> u32 {
    positive_env("DOCVORTEX_PDF_RENDER_DPI", DEFAULT_PDF_IMAGE_DPI)
}
/// 未显式要求关闭时，为小尺寸页面启用内容感知放大。
pub fn get_pdf_auto_upscale() -> bool {
    !matches!(
        std::env::var("DOCVORTEX_PDF_AUTO_UPSCALE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "0" | "false" | "no" | "off"
    )
}
/// 常规小页的放大上限。
pub const fn get_pdf_max_upscale_dpi() -> u32 {
    DEFAULT_MAX_UPSCALE_DPI
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct RasterOptions {
    pub dpi: Option<u32>,
    pub max_width_or_height: u32,
    pub auto_upscale: Option<bool>,
    pub max_upscale_dpi: Option<u32>,
}
impl Default for RasterOptions {
    /// 未指定上限时保留小页目标长边策略。
    fn default() -> Self {
        Self {
            dpi: None,
            max_width_or_height: DEFAULT_RENDER_MAX_EDGE,
            auto_upscale: None,
            max_upscale_dpi: None,
        }
    }
}
impl RasterOptions {
    /// 提交到隔离工作进程之前确定父进程环境的实际值。
    pub fn resolved(mut self) -> Self {
        self.dpi.get_or_insert_with(get_default_pdf_render_dpi);
        self.auto_upscale.get_or_insert_with(get_pdf_auto_upscale);
        self
    }
    /// 在公开 DPI 基础上计算常规比例和仅在有充分证据时启用的小页比例。
    fn scales(self, [w, h]: Size) -> (u32, f64, f64) {
        let (short, long) = (w.min(h), w.max(h));
        let dpi = self.dpi.unwrap_or_else(get_default_pdf_render_dpi);
        let cap = self.max_upscale_dpi.unwrap_or(DEFAULT_MAX_UPSCALE_DPI);
        let normal = (dpi, dpi as f64 / 72., 0.);
        if !self.auto_upscale.unwrap_or_else(get_pdf_auto_upscale) || cap <= dpi || short <= 0. {
            return normal;
        }
        let ratio = (841.890 / long).min(595.276 / short);
        if ratio <= 1.01 {
            return normal;
        }
        let regular = (dpi as f64 * ratio).min(cap as f64) / 72.;
        if self.max_upscale_dpi.is_some()
            || dpi != DEFAULT_PDF_IMAGE_DPI
            || (long * regular).ceil() >= SMALL_PAGE_EDGE as f64
        {
            return (dpi, regular, 0.);
        }
        (
            dpi,
            regular,
            clamp_render_scale_to_max_edge(SMALL_PAGE_EDGE as f64 / long, long, SMALL_PAGE_EDGE),
        )
    }
}
/// 调用请求的基础 DPI 不因源位图缺少细节而下调。
fn limit_bitmap(dpi: u32, scale: f64, bitmap: Option<f64>) -> f64 {
    bitmap
        .filter(|v| v.is_finite() && *v >= 0.)
        .map_or(scale, |v| scale.min(v.max(dpi as f64) / 72.))
}
/// 仅按页面几何估算渲染缩放，不访问原生对象。
pub fn compute_render_scale(
    size: Size,
    options: RasterOptions,
    bitmap_only_max_dpi: Option<f64>,
) -> f64 {
    let (dpi, regular, target) = options.scales(size);
    clamp_render_scale_to_max_edge(
        limit_bitmap(dpi, regular.max(target), bitmap_only_max_dpi),
        size[0].max(size[1]),
        options.max_width_or_height,
    )
}
/// 采用四字节上界预估单页位图，避免低估渲染租约占用。
pub fn estimate_page_image_bytes(size: Size, mut options: RasterOptions) -> u64 {
    options.max_width_or_height = DEFAULT_RENDER_MAX_EDGE;
    let scale = compute_render_scale(size, options, None);
    ((size[0] * scale).ceil() as u64)
        .saturating_mul((size[1] * scale).ceil() as u64)
        .saturating_mul(4)
}
/// 只有启用、无透明或裁剪且与可见页面相交的对象能支持额外放大。
fn eligible(n: &PageNode<'_, '_>, frame: Box4) -> bool {
    if !n.active() || n.has_clip() || n.has_transparency() {
        return false;
    }
    n.bounds().is_some_and(|b| {
        geo::nonempty(geo::intersection(
            mapped_box(b, |p| apply_matrix(p, n.parent)),
            frame,
        ))
    })
}
/// 使用像素/点比估算有效 DPI，额外返回完整覆盖页面的双轴最小比例。
fn image_resolution(n: &PageNode<'_, '_>, g: PageGeometry, can_fill: bool) -> Option<(f64, f64)> {
    let m = n.metadata()?;
    if m.width == 0 || m.height == 0 {
        return None;
    }
    let native = (n.parent == objects::IDENTITY
        && [m.horizontal_dpi, m.vertical_dpi]
            .iter()
            .all(|v| v.is_finite() && *v > 0.))
    .then(|| f64::from(m.horizontal_dpi.max(m.vertical_dpi)));
    if !can_fill && let Some(dpi) = native {
        return Some((dpi, 0.));
    }
    let [a, b, c, d, _, _] = n.matrix;
    let (w, h) = (hypot(a, b), hypot(c, d));
    if ![w, h].iter().all(|x| x.is_finite() && *x > 1e-6) {
        return native.map(|dpi| (dpi, 0.));
    }
    let (px, py) = (f64::from(m.width), f64::from(m.height));
    let dpi = native.unwrap_or_else(|| (px * 72. / w).max(py * 72. / h));
    if can_fill
        && (b.abs().max(c.abs()) <= 1e-6 || a.abs().max(d.abs()) <= 1e-6)
        && let Some(region) = objects::image_box(n.matrix, PageGeometry { rotation: 0, ..g })
        && [
            region[0],
            region[1],
            g.bbox.2 - g.bbox.0 - region[2],
            g.bbox.3 - g.bbox.1 - region[3],
        ]
        .iter()
        .all(|&m| m <= 0.001)
    {
        return Some((dpi, (px / w).min(py / h)));
    }
    Some((dpi, 0.))
}
/// 完整覆盖页面的唯一位图还须核验隔离渲染 Alpha。
fn opaque(n: &PageNode<'_, '_>) -> bool {
    let Some([a, b, c, d, _, _]) = n.local_matrix() else {
        return false;
    };
    if (a.abs() + c.abs()).max(b.abs() + d.abs()) > DEFAULT_RENDER_MAX_EDGE as f64 {
        return false;
    }
    n.bitmap(true, (DEFAULT_RENDER_MAX_EDGE as usize).pow(2))
        .is_some_and(|p| p.mode == "BGRA" && p.data.iter().skip(3).step_by(4).all(|&a| a == 255))
}
/// 按原栈顺序探测最多 256 个对象，不因进入 Form 而绕过预算或启用不可见内容。
fn inspected(page: &PdfPage<'_>, dpi: u32, regular: f64, target: f64) -> Option<f64> {
    let frame = page.geometry.bbox.into();
    let (mut visited, mut painted) = (0, 0);
    let (mut bitmap_only, mut vector_detail, mut unknown) = (true, false, false);
    let mut dpis = Vec::new();
    let mut full = None;
    let mut stack = vec![(None, 0, target != 0.)];
    while let Some((container, depth, open)) = stack.pop() {
        if depth > 15 {
            return None;
        }
        let remaining = 256 - visited;
        let (count, children) = page.inner.children(container.as_ref(), remaining).ok()?;
        if count > remaining && !open {
            return None;
        }
        for n in children {
            if !n.valid {
                return None;
            }
            let detail = match n.kind() {
                NodeKind::Text => {
                    let mode = n.text_mode()?;
                    if mode == 3 {
                        continue;
                    }
                    !matches!(mode, -1 | 7)
                }
                NodeKind::Path => {
                    let (active, segments) = n.path_mode()?;
                    if !active {
                        continue;
                    }
                    painted += 1;
                    if segments < 0 {
                        return None;
                    }
                    if painted == 1 && segments <= 5 {
                        continue;
                    }
                    segments > 5
                }
                NodeKind::Form => {
                    stack.push((Some(n), depth + 1, open && eligible(&n, frame)));
                    continue;
                }
                NodeKind::Image => {
                    let (res, scale) =
                        image_resolution(&n, page.geometry, open && eligible(&n, frame))?;
                    dpis.push(res);
                    if scale > 0. {
                        full = Some((n, scale))
                    }
                    continue;
                }
                _ => {
                    unknown = true;
                    false
                }
            };
            bitmap_only = false;
            if target == 0. {
                return Some(regular);
            }
            if detail && !vector_detail && open {
                vector_detail = eligible(&n, frame)
            }
        }
        visited += count;
        if visited > 256 {
            return Some(if vector_detail && dpis.is_empty() {
                target
            } else {
                regular
            });
        }
    }
    if full.is_none() && vector_detail {
        return Some(target);
    }
    if dpis.len() == 1
        && !unknown
        && let Some((n, s)) = full
        && s > regular
        && opaque(&n)
    {
        return Some(target.min(s));
    }
    Some(if bitmap_only {
        limit_bitmap(dpi, regular, dpis.into_iter().reduce(f64::max))
    } else {
        regular
    })
}
/// 普通页面沿用基础比例，只有小页才执行原生内容探测。
pub fn resolve_page_render_scale(page: &PdfPage<'_>, options: RasterOptions) -> f64 {
    let g = page.geometry;
    let (dpi, regular, target) = options.scales([g.width, g.height]);
    let scale = if regular > dpi as f64 / 72. {
        inspected(page, dpi, regular, target).unwrap_or(regular)
    } else {
        regular
    };
    clamp_render_scale_to_max_edge(scale, g.width.max(g.height), options.max_width_or_height)
}
#[derive(Clone, Debug)]
pub struct PdfPageImage {
    pub image: ImageArray,
    pub scale: f64,
}
/// 把原生结果交给独立 RGB 数组，离开方法时不保留位图句柄。
fn render_at(page: &PdfPage<'_>, scale: f64) -> Result<PdfPageImage> {
    let rgb = page.inner.render(scale).map_err(read_error)?;
    let image = ImageArray::new(rgb.width as usize, rgb.height as usize, 3, rgb.data)?;
    Ok(PdfPageImage { image, scale })
}
/// 使用自适应 DPI 选项输出图像和实际点到像素比例。
pub fn page_to_image(page: &PdfPage<'_>, options: RasterOptions) -> Result<PdfPageImage> {
    render_at(page, resolve_page_render_scale(page, options))
}
impl PdfDocument {
    /// 预览接口只使用显式或文档默认缩放以及文档长边上限。
    pub fn render_page(&self, index: usize, scale: Option<f64>) -> Result<PdfPageImage> {
        let scale = scale.unwrap_or(self.options.render_scale);
        if scale <= 0. {
            return Err(invalid("scale must be greater than 0"));
        }
        let page = self.page(index).map_err(read_error)?;
        let edge = page.geometry.width.max(page.geometry.height);
        render_at(
            &page,
            clamp_render_scale_to_max_edge(scale, edge, self.options.render_max_edge),
        )
    }
    /// 先渲染整页，然后按归一化视觉坐标外扩取整并编码。
    pub fn render_image(
        &self,
        index: usize,
        bbox: Option<Box4>,
        format: ImageFormat,
        scale: Option<f64>,
    ) -> Result<ImageArtifact> {
        if bbox.is_some_and(|b| !b.iter().all(|v| v.is_finite()) || !geo::nonempty(b)) {
            return Err(invalid(
                "bbox must be a finite, non-empty normalized rectangle",
            ));
        }
        let mut image = self.render_page(index, scale)?.image;
        if let Some(b) = bbox {
            image = crop_pil_image(b, &image)?;
            if image.width() == 0 || image.height() == 0 {
                return Err(invalid("bbox does not intersect the rendered page"));
            }
        }
        encode_image(&image, format)
    }
    /// 现有区域接口返回裸 JPEG 数据。
    pub fn crop_image(&self, bbox: Box4, index: usize) -> Result<Vec<u8>> {
        Ok(self
            .render_image(index, Some(bbox), ImageFormat::Jpeg, None)?
            .data)
    }
}
