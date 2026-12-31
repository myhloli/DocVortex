//! 从已验证的语义模型和素材生成可选中文字的 PDF，保留原始页框或自动重排。
mod canvas;
mod context;
mod fonts;
mod math;
mod paragraph;
use context::{Context, Diagnostics, Location};
mod blocks;
mod flow;
mod original;
mod reflow;
mod spatial;
mod style;
mod table;
use crate::{PdfLayout, PdfRenderOptions};
use canvas::Canvas;
use docvortex_common::layout::read_layout_geometry;
use docvortex_schema::{
    BlockType, Diagnostic, FileSuffix, MiddleJson, Result, inline_text, invalid,
};

/// 显式标题优先，清除元数据控制字符并折叠多行空白。
fn title(middle: &MiddleJson, explicit: Option<&str>) -> String {
    let normalize = |s: &str| {
        s.chars()
            .map(|c| {
                if c == '\x7f' {
                    '�'
                } else {
                    paragraph::cleaned(c)
                }
            })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let selected = if let Some(s) = explicit {
        Some(normalize(s))
    } else {
        middle
            .pages
            .iter()
            .flat_map(|p| &p.blocks)
            .filter(|b| b.kind == BlockType::DocTitle)
            .map(|b| normalize(&inline_text(b.spans())))
            .find(|s| !s.is_empty())
    };
    selected
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "DocVortex Document".into())
}
/// 生成含可选中文字的 PDF，调用方可通过带诊断的入口获取排版过程详情。
pub fn render_pdf(middle: &MiddleJson, options: &PdfRenderOptions<'_>) -> Result<Vec<u8>> {
    render_pdf_with_diagnostics(middle, options).map(|v| v.0)
}
/// 返回本次调用独有的有序诊断，自动布局仅在 PDF 几何无效时降级为重排。
pub fn render_pdf_with_diagnostics(
    middle: &MiddleJson,
    options: &PdfRenderOptions<'_>,
) -> Result<(Vec<u8>, Vec<Diagnostic>)> {
    generate(middle, options, math::FormulaCache::default(), None)
}
/// 公式缓存按 PDF 独立创建，位图缓存可由同一导出快照共享。
pub(super) fn render_with_cache(
    middle: &MiddleJson,
    options: &PdfRenderOptions<'_>,
    images: Option<&crate::WebpCache>,
) -> Result<(Vec<u8>, Vec<Diagnostic>)> {
    generate(middle, options, math::FormulaCache::default(), images)
}
/// 前置完成版式校验，确保素材提供者只在实际走到对应内容时才被调用。
fn generate(
    middle: &MiddleJson,
    options: &PdfRenderOptions<'_>,
    cache: math::FormulaCache,
    images: Option<&crate::WebpCache>,
) -> Result<(Vec<u8>, Vec<Diagnostic>)> {
    let suffix = middle.metadata.file_suffix;
    if options.layout == PdfLayout::Original && suffix != FileSuffix::Pdf {
        return Err(invalid(format!(
            "Original PDF layout does not support source format: {suffix}"
        )));
    }
    let mut fallback = None;
    let geometry = if suffix == FileSuffix::Pdf && options.layout != PdfLayout::Reflow {
        match read_layout_geometry(middle) {
            Ok(sizes) => Some(sizes),
            Err(e) if options.layout == PdfLayout::Original => return Err(e),
            Err(e) => {
                fallback = Some(Diagnostic::new(
                    "pdf_layout_reflow_fallback",
                    e.message,
                    None,
                ));
                None
            }
        }
    } else {
        None
    };
    let mut ctx = Context::new(middle, options.asset_resolver, geometry.is_some());
    ctx.sources.cache = images;
    ctx.formulas = cache;
    if let Some(item) = fallback {
        ctx.diagnostics.insert(item);
    }
    let mut canvas = Canvas::new();
    if let Some(sizes) = geometry {
        original::render(&mut ctx, middle, &sizes, &mut canvas)?
    } else {
        reflow::render(&mut ctx, middle, &mut canvas)?
    }
    let bytes = canvas.finish(
        &title(middle, options.document_title.as_deref()),
        ctx.original,
    )?;
    Ok((bytes, ctx.diagnostics.into_vec()))
}
#[cfg(test)]
mod tests;
