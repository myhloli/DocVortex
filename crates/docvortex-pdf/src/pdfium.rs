//! PDFium 重写结果显式保留原页号。空选区或无有效页时复用原件，运行时或字体故障仍交给调用者。
use super::*;
pub use raw::{PdfiumRuntimeInfo, initialize_pdfium_runtime, pdfium_guard};
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PdfiumRewriteResult {
    pub pdf_bytes: Vec<u8>,
    pub retained_page_indices: Option<Vec<usize>>,
    pub broken_page_indices: Vec<usize>,
    pub used_original: bool,
}
/// 页列表优先于闭区间，负的结束页号与缺省值均指文档末尾。
fn selected(count: usize, start: i64, end: Option<i64>, indices: Option<&[i64]>) -> Vec<usize> {
    if let Some(ids) = indices {
        let mut pages: Vec<_> = ids
            .iter()
            .filter_map(|&i| usize::try_from(i).ok().filter(|&i| i < count))
            .collect();
        pages.sort_unstable();
        pages.dedup();
        return pages;
    }
    let right = end
        .and_then(|i| usize::try_from(i).ok())
        .map_or(count, |r| r.saturating_add(1).min(count));
    (start.max(0) as usize..right).collect()
}
/// 直接重写失败后逐页探测，记录不可读取的原页。不吞掉字体和运行库初始化错误。
pub fn safe_rewrite_pdf_bytes_with_pdfium_result(
    data: &[u8],
    start_page_id: i64,
    end_page_id: Option<i64>,
    page_indices: Option<&[i64]>,
) -> PdfResult<PdfiumRewriteResult> {
    let original = |broken_page_indices| PdfiumRewriteResult {
        pdf_bytes: data.to_vec(),
        broken_page_indices,
        used_original: true,
        ..Default::default()
    };
    let input = match raw::PdfDocument::open(data) {
        Ok(doc) => doc,
        Err(e @ PdfError::Font(_) | e @ PdfError::Runtime(_)) => return Err(e),
        Err(_) => return Ok(original(vec![])),
    };
    let ids = selected(input.page_count(), start_page_id, end_page_id, page_indices);
    if ids.is_empty() {
        return Ok(original(vec![]));
    }
    let attempt = |ids: &[usize]| -> PdfResult<Option<Vec<u8>>> {
        match input.import_pages(ids) {
            Ok(v) if !v.is_empty() => Ok(Some(v)),
            Err(e @ PdfError::Font(_) | e @ PdfError::Runtime(_)) => Err(e),
            _ => Ok(None),
        }
    };
    if let Some(pdf_bytes) = attempt(&ids)? {
        return Ok(PdfiumRewriteResult {
            pdf_bytes,
            retained_page_indices: Some(ids),
            ..Default::default()
        });
    }
    let mut good = vec![];
    let mut bad = vec![];
    for i in ids {
        match input.page(i) {
            Ok(_) => good.push(i),
            Err(e @ PdfError::Font(_) | e @ PdfError::Runtime(_)) => return Err(e),
            Err(_) => bad.push(i),
        }
    }
    if good.is_empty() {
        return Ok(original(bad));
    }
    Ok(if let Some(pdf_bytes) = attempt(&good)? {
        PdfiumRewriteResult {
            pdf_bytes,
            retained_page_indices: Some(good),
            broken_page_indices: bad,
            used_original: false,
        }
    } else {
        original(vec![])
    })
}
