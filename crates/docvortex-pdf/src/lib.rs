//! DocVortex 的 PDF 文档和页面接口。原生句柄始终受 PDFium 层管理，上层只操作安全借用和独立数据。
#![forbid(unsafe_code)]
pub use docvortex_core::geometry::{Box4, Size};
use docvortex_pdfium as raw;
use docvortex_schema::{DocumentError, Result, invalid};
pub use raw::{
    PageGeometry, PdfError, PdfResult, PdfiumRuntimeInfo, RgbImage, initialize_pdfium_runtime,
    pdfium_guard,
};
use std::sync::Arc;
pub const POINTS_PER_INCH: f64 = 72.;
pub const DEFAULT_RENDER_DPI: u32 = 200;
pub const DEFAULT_RENDER_SCALE: f64 = DEFAULT_RENDER_DPI as f64 / POINTS_PER_INCH;
pub const DEFAULT_RENDER_MAX_EDGE: u32 = 3500;

pub mod text;
pub use text::{Bbox, Char, Font, Line, PdfPageTextGeometry, Span};
mod document;
pub use document::{PdfDocument, PdfOptions, PdfPage, PdfPageSnapshot, PdfTextSnapshot};
/// 上层错误保留底层预算与读取的分类。
pub(crate) fn read_error(e: PdfError) -> DocumentError {
    match e {
        PdfError::Limit(_) => DocumentError::limit(e.to_string(), None),
        PdfError::Page(_) => invalid("Failed to load page."),
        _ => invalid(e.to_string()),
    }
}
pub use text::get_lines_from_chars;
mod paint;
mod unicode;
mod vector;
pub use vector::*;
mod annotations;
pub use annotations::PdfLinkAnnotation;
pub mod objects;
pub use objects::{FormGeometry, PdfFormInfo};
pub use objects::{PdfImageInfo, PdfPageObjects};
pub mod raster;
pub use raster::{PdfPageImage, RasterOptions};
pub mod images;
pub mod pdfium;
pub use pdfium::{PdfiumRewriteResult, safe_rewrite_pdf_bytes_with_pdfium_result};
pub mod classification;
pub mod session;
pub mod visuals;
pub use session::{PdfRenderSession, RenderRequest, SessionOptions};
pub mod layout;
pub mod structure;
pub use structure::{PdfStructure, read_pdf_structure};
pub mod marked_content;
pub use marked_content::{MarkedObject, MarkedPage, read_marked_page};
pub mod pagination;
pub mod visualization;
