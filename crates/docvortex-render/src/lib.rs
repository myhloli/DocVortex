//! 从同一份 Middle 文档派生多格式输出，只在需要合并时复制具体块。
#![forbid(unsafe_code)]
/// PDF 字体子集和公式轮廓共享一个 STIX 字体。
static STIX_DATA: &[u8] = include_bytes!("../../../resources/pdf/STIXTwoMath-Regular.ttf");

pub mod contracts;
pub use contracts::*;
pub mod fragments;
pub mod markdown;
pub mod planner;

#[cfg(test)]
mod tests;
pub use markdown::render_markdown;
mod structured;
pub use structured::render_structured_content;

/// 渲染未物化的语义文档。只对显式传入的参数执行格式匹配，不改写原始内容。
pub fn render(
    middle: &docvortex_schema::MiddleJson,
    target: RenderFormat,
    options: Option<&RenderOptions<'_>>,
) -> docvortex_schema::Result<RenderOutput> {
    render_with_diagnostics(middle, target, options, None).map(|(out, _)| out)
}

/// SDK 的快照入口只共享转码后的图片，每次调用单独收集诊断并验证格式。
pub fn render_with_diagnostics(
    middle: &docvortex_schema::MiddleJson,
    target: RenderFormat,
    options: Option<&RenderOptions<'_>>,
    images: Option<&WebpCache>,
) -> docvortex_schema::Result<(RenderOutput, Vec<docvortex_schema::Diagnostic>)> {
    let defaults;
    let options = if let Some(opts) = options {
        opts
    } else {
        defaults = target.default_options();
        &defaults
    };
    if options.format() != target {
        return Err(docvortex_schema::invalid(format!(
            "{} output requires {}",
            target.as_str().to_ascii_uppercase(),
            target.options_name()
        )));
    }
    let output = match options {
        RenderOptions::Docx(opts) => {
            RenderOutput::Bytes(docx::render_with_cache(middle, opts, images)?)
        }
        RenderOptions::Epub(opts) => {
            RenderOutput::Bytes(epub::render_with_cache(middle, opts, images)?)
        }
        RenderOptions::Latex(opts) => RenderOutput::Text(render_latex(middle, opts)?),
        RenderOptions::Html(opts) => RenderOutput::Text(render_html(middle, opts)?),
        RenderOptions::Markdown(opts) => RenderOutput::Text(render_markdown(middle, opts)?),
        RenderOptions::StructuredContent(opts) => {
            RenderOutput::Structured(render_structured_content(middle, opts)?)
        }
        RenderOptions::Pdf(opts) => {
            let (bytes, diagnostics) = pdf::render_with_cache(middle, opts, images)?;
            return Ok((RenderOutput::Bytes(bytes), diagnostics));
        }
    };
    Ok((output, vec![]))
}
pub mod html;
pub use html::render_html;
mod cell;
pub mod grid;
pub mod latex;
pub use latex::render_latex;
pub mod epub;
pub mod formula;
mod list_style;
mod raster;
pub use raster::WebpCache;
mod xml;
pub use epub::render_epub;
pub mod docx;
pub use docx::{DocxRenderError, render_docx};
pub mod pdf;

pub use pdf::{render_pdf, render_pdf_with_diagnostics};
