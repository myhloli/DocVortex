//! 文档级视觉尺寸和原件页码映射，复用公共布局扩展的舍入、合并和检查逻辑。
use super::*;
pub use docvortex_common::layout::*;
use docvortex_schema::Diagnostic;
use serde_json::{Value, json};
/// 对每个局部页读取旋转后的实际尺寸，失败只影响相应页的可用性。
pub fn extract_layout_geometry(
    document: &PdfDocument,
    page_indices: Option<&[usize]>,
) -> (Value, Vec<Diagnostic>) {
    geometry_from_sizes(document.page_count(), page_indices, |local| {
        document
            .page_size(local)
            .map_err(|e| read_error(e).to_string())
    })
}

/// 允许调用方复用已打开文档的逐页尺寸，统一舍入和读取失败的诊断。
pub fn geometry_from_sizes(
    count: usize,
    page_indices: Option<&[usize]>,
    mut read: impl FnMut(usize) -> std::result::Result<Size, String>,
) -> (Value, Vec<Diagnostic>) {
    let mut pages = Vec::new();
    let mut diagnostics = Vec::new();
    for local in 0..page_indices.map_or(count, <[usize]>::len) {
        let page = page_indices.map_or(local, |v| v[local]);
        let dim = read(local).and_then(|size| {
            match size.map(|value| round_layout_dimension(&json!(value)).filter(|&v| v != 0)) {
                [Some(w), Some(h)] => Ok((w, h)),
                _ => Err("page dimensions must round to positive integer points".into()),
            }
        });
        match dim {
            Ok((w, h)) => pages.push(json!({"page_idx":page,"width_pt":w,"height_pt":h})),
            Err(e) => diagnostics.push(Diagnostic::new(
                "pdf_layout_geometry_unavailable",
                format!("page_idx={page}: {e}"),
                Some(page),
            )),
        }
    }
    (json!({"version":1,"pages":pages}), diagnostics)
}
