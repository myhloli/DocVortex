//! 图像与 PDF 分页。将决定边界的计划和按计划实际写出两步分离。
#![forbid(unsafe_code)]
use docvortex_schema::{DocumentError, Result, invalid};
use sha2::{Digest, Sha256};
/// 用完整字节的 SHA-256 作为冻结计划及输入身份。
pub(crate) fn digest(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}
/// 保留原版分页限额类名，宿主可以按错误类别处理。
fn limit(message: impl Into<String>) -> DocumentError {
    let mut e = DocumentError::limit(message, None);
    e.format = Some(docvortex_schema::FormatException::ImagePaginationLimitError);
    e
}
mod contracts;
pub use contracts::*;
mod folds;
mod planner;
pub use planner::{PlanningContext, plan_rgb_array};
mod normalized;
mod pdf;
/// 单次调用的资源配置。只有差分工具可调整内存线及分批大小，生产入口使用固定上限。
#[derive(Clone, Copy, Debug)]
#[cfg_attr(feature = "validation", derive(serde::Deserialize))]
pub struct Limits {
    memory: usize,
    single: usize,
    threshold: usize,
    batch: usize,
    chunk: usize,
    forced: bool,
    warning_pixels: Option<usize>,
}
impl Default for Limits {
    /// 固定 v0.11.2 的实际解码、单图适配与流式阈值。
    fn default() -> Self {
        Self {
            memory: 80_000_000,
            single: 80_000_000,
            threshold: 50_000_000,
            batch: 1024 * 1024,
            chunk: 256 * 1024,
            forced: false,
            warning_pixels: Some(89_478_485),
        }
    }
}
mod png_reader;
mod streaming;
/// 原图到单页或多页 PDF。省略选项保留旧式 JPEG 单页，传入默认选项开启自动分析。
pub fn prepare_image_pdf(
    image_bytes: &[u8],
    pagination: Option<ImagePaginationOptions>,
) -> Result<PreparedImagePdf> {
    Limits::default().prepare(image_bytes, pagination, "/Perceptual", true)
}
/// 校验源字节、像素和颜色身份，依照冻结边界重放。
pub fn replay_image_pdf(
    image_bytes: &[u8],
    plan: &ImagePaginationPlan,
) -> Result<PreparedImagePdf> {
    Limits::default().replay(image_bytes, plan)
}
impl Limits {
    /// 只在显式自动模式下启用分批解码与 JPEG 草稿。单图 PDF 路径另外禁止横向折页。
    fn prepare(
        &self,
        data: &[u8],
        pagination: Option<ImagePaginationOptions>,
        intent: &str,
        allow_folds: bool,
    ) -> Result<PreparedImagePdf> {
        let o = pagination.unwrap_or(ImagePaginationOptions {
            mode: PaginationMode::None,
            ..Default::default()
        });
        o.validate()?;
        let legacy = pagination.is_none();
        let (divisor, original_size) =
            if !legacy && o.mode == PaginationMode::Auto && o.encoding == Encoding::Auto {
                normalized::draft(data, o.max_source_pixels, self, None)?
            } else {
                (1, None)
            };
        let pixels = png_reader::pixels(data);
        if !legacy {
            if pixels > o.max_source_pixels {
                return Err(limit(normalized::SOURCE_LIMIT));
            }
            if pixels > self.threshold {
                let info = png_reader::probe(data, o.max_source_pixels)?;
                if info.can_stream(&o, self)
                    && (o.encoding != Encoding::Jpeg || o.should_paginate(info.w, info.h))
                {
                    return streaming::prepare(data, info, o, intent, self);
                }
                self.check(pixels, o.max_source_pixels)?;
            }
        }
        let max = if legacy {
            o.max_source_pixels.min(self.memory)
        } else {
            o.max_source_pixels
        };
        let img = normalized::open(data, max, self, !legacy, divisor, !legacy)?;
        let mut ctx = PlanningContext::new(o, digest(data));
        ctx.original_size = original_size;
        ctx.orientation = img.orientation;
        ctx.source_mode = img.mode;
        ctx.profile = img.profile.as_deref();
        ctx.passthrough_jpeg = o.encoding == Encoding::Auto && img.jpeg.is_some();
        ctx.allow_folds = allow_folds;
        ctx.legacy = legacy;
        if legacy {
            ctx.algorithm_version = "legacy-single-page-v1";
        }
        let mut plan = plan_rgb_array(&img.rgb, img.width, img.height, ctx)?;
        if divisor != 1 {
            plan.diagnostics.push(PaginationDiagnostic::new(
                "jpeg_draft",
                format!("超大 JPEG 按 1/{divisor} 解码，分页坐标使用解码后的像素"),
                None,
            ))
        }
        if img.profile.is_some() && intent != "/Perceptual" {
            plan.diagnostics.push(PaginationDiagnostic::new(
                "pdf_image_rendering_intent",
                intent,
                None,
            ))
        }
        let pdf_bytes = pdf::encode(&img.rgb, &plan, img.profile.as_deref(), img.jpeg, false)?;
        Ok(PreparedImagePdf { pdf_bytes, plan })
    }
    /// 先验源摘要，后验规范化语义。错误不能触发隐式重新规划。
    fn replay(&self, data: &[u8], plan: &ImagePaginationPlan) -> Result<PreparedImagePdf> {
        plan.validate()?;
        if plan.pixel_encoding == PixelEncoding::LegacyJpeg {
            return Err(invalid(
                "Legacy JPEG replay requires the cached original PDF",
            ));
        }
        if digest(data) != plan.source_sha256 {
            return Err(invalid("Source bytes do not match the frozen plan"));
        }
        let pixels = plan.width_px * plan.height_px;
        let max = plan.options.max_source_pixels;
        if plan.axis == Axis::Y && pixels > self.threshold && data.starts_with(png_reader::MAGIC) {
            match png_reader::probe(data, max) {
                Ok(p)
                    if p.can_stream(&plan.options, self)
                        && (plan.status != PaginationStatus::NotNeeded
                            || plan.pixel_encoding == PixelEncoding::FlateRgb) =>
                {
                    return streaming::replay(p, plan, self);
                }
                Err(e) if pixels > self.memory || e.format.is_some() => return Err(e),
                _ => {}
            }
        }
        let divisor = if plan.diagnostics.iter().any(|x| x.code == "jpeg_draft") {
            let mut size = [plan.width_px, plan.height_px];
            if matches!(plan.source_orientation, 5..=8) {
                size.reverse()
            }
            normalized::draft(data, max, self, Some(size))?.0
        } else {
            1
        };
        let img = normalized::open(
            data,
            max,
            self,
            true,
            divisor,
            plan.normalized_icc_sha256.is_some(),
        )?;
        if (img.width, img.height) != (plan.width_px, plan.height_px) {
            return Err(invalid(pdf::BAD_GEOMETRY));
        }
        let pdf_bytes = pdf::encode(&img.rgb, plan, img.profile.as_deref(), img.jpeg, true)?;
        Ok(PreparedImagePdf {
            plan: plan.clone(),
            pdf_bytes,
        })
    }
    /// 仅为原项目资源限额测试提供按次注入的入口，不设置进程全局状态。
    #[cfg(feature = "validation")]
    pub fn check_prepare(
        &self,
        data: &[u8],
        o: Option<ImagePaginationOptions>,
    ) -> Result<PreparedImagePdf> {
        self.prepare(data, o, "/Perceptual", true)
    }
    /// 按捕获的行批次和内存限额验证冻结重放。
    #[cfg(feature = "validation")]
    pub fn check_replay(&self, data: &[u8], p: &ImagePaginationPlan) -> Result<PreparedImagePdf> {
        self.replay(data, p)
    }
}
mod single;
/// 宿主匹配分页预算异常时检查 DocumentError 的 format 标记。
pub use docvortex_schema::FormatException::ImagePaginationLimitError;
pub use single::{prepare_single_image_pdf, read_single_image_rgb};

#[cfg(test)]
mod tests;

/// 按 PDFDocument.from_image 的渲染参数构造旧式单页。物理页尺寸由取整到整数的 DPI 决定。
pub fn image_to_pdf_at_dpi(data: &[u8], dpi: f64) -> Result<Vec<u8>> {
    if !dpi.is_finite() {
        return Err(invalid("Expected finite render scale"));
    }
    let limits = Limits::default();
    let img = normalized::open(data, limits.memory, &limits, false, 1, false)?;
    let mut pdf = pdf::Writer::new(
        dpi.round_ties_even().max(1.),
        None,
        "/Perceptual",
        false,
        true,
    )?;
    pdf.page(
        &img.rgb,
        img.width,
        img.height,
        PixelEncoding::LegacyJpeg,
        None,
    )?;
    Ok(pdf.finish())
}
pub mod native;
