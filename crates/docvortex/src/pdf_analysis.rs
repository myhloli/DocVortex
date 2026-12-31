//! 原始文档负责属性和标签树，选页副本负责几何、分类和最终裁图。所有临时页在本次调用内释放。
use super::*;
use schema::Extensions;
use std::time::Instant;

/// 读取用户要求的独立选页，引擎拒绝某页时保留损坏页列表和原始索引。
fn selected(doc: &PdfDocument, range: &str) -> Result<Option<pdf::PdfiumRewriteResult>> {
    let indices = page_range::parse_page_range(range, doc.page_count())?;
    if indices.iter().copied().eq(0..doc.page_count()) {
        return Ok(None);
    }
    let ids = indices.into_iter().map(|v| v as i64).collect::<Vec<_>>();
    pdf::safe_rewrite_pdf_bytes_with_pdfium_result(doc.bytes(), 0, None, Some(&ids))
        .map(Some)
        .map_err(pdf_error)
}
/// 将底层 PDFium 失败转换为 SDK 的文档错误。
fn pdf_error(e: docvortex_pdfium::PdfError) -> DocumentError {
    DocumentError::format(schema::FormatException::PdfiumError, e.to_string())
}
/// 自动分类只对缺少完整可信结构的文档执行；显式 OCR 请求仍返回既有的可识别错误。
pub(super) fn analyze(
    original: &PdfDocument,
    input: &source::PreparedSource<'_>,
    opts: &ParseOptions,
    start: Instant,
) -> Result<AnalysisResult> {
    let (props, messages) = crate::pdf_metadata::read_pdf_properties(original);
    let mut diagnostics = messages
        .into_iter()
        .map(|s| Diagnostic::new("read_metadata_failed", s, None))
        .collect::<Vec<_>>();
    let mut map = None;
    let mut broken = vec![];
    let rewritten;
    let doc = if let Some(v) = selected(original, &input.page_range)? {
        if !v.used_original {
            map = v.retained_page_indices
        }
        broken = v.broken_page_indices;
        rewritten = PdfDocument::open(v.pdf_bytes).map_err(pdf_error)?;
        &rewritten
    } else {
        original
    };
    if opts.parse_mode == "ocr" {
        return Err(analysis::ocr_error());
    }
    let tag = if opts.pdf_structure == "auto" {
        docvortex_flash::tagged::prepare_tagged_analysis(original, map.as_deref(), false)?
    } else {
        None
    };
    if opts.parse_mode == "auto"
        && !tag.as_ref().is_some_and(|t| t.complete())
        && doc.classify().map_err(pdf_error)? == "ocr"
    {
        return Err(analysis::ocr_error());
    }
    let (mut geometry, warnings) = layout::extract_layout_geometry(doc, map.as_deref());
    diagnostics.extend(warnings);
    let mut result = docvortex_flash::predict_prepared(doc, tag)?;
    diagnostics.extend(result.diagnostics);
    pdf::visuals::attach_visual_block_images_from_pdf(
        doc,
        &mut result.pages,
        64,
        pdf::SessionOptions::default(),
        None,
    )?;
    layout::attach_layout_image_rotations(&mut geometry, &result.pages, map.as_deref())?;
    let mut extensions = Extensions::new();
    extensions.insert(layout::LAYOUT_EXTENSION.into(), geometry);
    extensions.extend(result.extensions);
    if let Some(name) = &input.original_suffix {
        extensions.insert("source_file_suffix".into(), name.as_str().into());
    }
    let model_json = ModelJson::new(
        DocumentMetadata::new(FileSuffix::Pdf, Some(props)),
        result.pages,
        map.unwrap_or_default(),
        extensions,
    )?;
    diagnostics.extend(broken.into_iter().map(|n| {
        Diagnostic::new(
            "broken_page",
            "The selected PDF page could not be loaded",
            Some(n),
        )
    }));
    Ok(AnalysisResult {
        model_json,
        assets: AssetStore::new(),
        diagnostics,
        elapsed_seconds: start.elapsed().as_secs_f64(),
    })
}
