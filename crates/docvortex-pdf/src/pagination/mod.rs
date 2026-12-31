//! 原生长页自适应。普通页透传，候选页优先提取原图，再尝试可验证的矢量切片。
use super::*;
pub use docvortex_pagination::SingleImageStatus as LongPageStatus;
use docvortex_pagination::{
    Encoding, ImagePaginationOptions, ImagePaginationPlan, PaginationMode, PlanningContext, native,
    plan_rgb_array,
};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
mod grid;
mod preflight;
mod protection;
use grid::Grid;
use protection::Ranges;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NativeStrategy {
    #[default]
    Auto,
    Vector,
    Raster,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LongPageOptions {
    pub pagination: ImagePaginationOptions,
    pub render_max_width: usize,
    pub native_strategy: NativeStrategy,
}
impl Default for LongPageOptions {
    /// 采用原版的自适应优先级和整页光栅上限。
    fn default() -> Self {
        Self {
            pagination: ImagePaginationOptions::default(),
            render_max_width: 1440,
            native_strategy: NativeStrategy::Auto,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageStrategy {
    Passthrough,
    ExtractImage,
    VectorSplit,
    RenderPage,
    Mixed,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PagePaginationMapping {
    pub output_page_index: usize,
    pub source_page_index: usize,
    pub slice_index: usize,
    pub source_y_range_pt: Size,
    pub strategy: PageStrategy,
}
#[derive(Debug, Clone, Serialize)]
pub struct PreparedLongPagePdf {
    pub status: LongPageStatus,
    #[serde(skip)]
    pub pdf_bytes: Vec<u8>,
    pub source_pdf_sha256: String,
    pub strategy: Option<PageStrategy>,
    pub plan: Option<ImagePaginationPlan>,
    #[serde(skip)]
    pub source_image_bytes: Option<Vec<u8>>,
    pub source_page_size_pt: Option<Size>,
    pub render_scale: Option<f64>,
    pub protected_ranges: Ranges,
    pub reason: Option<String>,
    pub page_mappings: Vec<PagePaginationMapping>,
    pub source_page_count: Option<usize>,
    pub output_page_count: Option<usize>,
    pub vector_fallback_reason: Option<String>,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(feature = "validation", derive(Deserialize))]
pub struct Limits {
    file: usize,
    native: usize,
    memory: usize,
    stream: usize,
    ops: usize,
    count: usize,
    glyph: usize,
    slices: usize,
    #[cfg(feature = "validation")]
    remove_text: bool,
    #[cfg(feature = "validation")]
    retry: bool,
    #[cfg(feature = "validation")]
    broken: bool,
}
impl Default for Limits {
    /// 仅差分入口可调整这些解码与展开上限。
    fn default() -> Self {
        Self {
            file: 256 << 20,
            native: 100000,
            memory: 80000000,
            stream: 64 << 20,
            ops: 100000,
            count: 1024,
            glyph: 32768,
            slices: 256 << 20,
            #[cfg(feature = "validation")]
            remove_text: false,
            #[cfg(feature = "validation")]
            retry: false,
            #[cfg(feature = "validation")]
            broken: false,
        }
    }
}
#[derive(Debug)]
enum Issue {
    Structure,
    Unsupported(String),
    Skip(String),
    Failure(DocumentError),
}
use Issue::{Failure, Skip, Structure, Unsupported};
type Checked<T> = std::result::Result<T, Issue>;
impl From<DocumentError> for Issue {
    /// 预算和参数错误原样上抛，禁止隐式降低质量。
    fn from(e: DocumentError) -> Self {
        Failure(e)
    }
}
impl From<lopdf::Error> for Issue {
    /// 源对象结构损坏时透传原件。
    fn from(_: lopdf::Error) -> Self {
        Structure
    }
}
/// 标记与图像分页同类的资源预算错误。
fn limit(msg: &str) -> DocumentError {
    let mut e = DocumentError::limit(msg, None);
    e.format = Some(docvortex_schema::FormatException::ImagePaginationLimitError);
    e
}
/// 对 PDF 原件和可重放 PNG 使用同一身份规则。
fn digest(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}
impl PreparedLongPagePdf {
    /// 规划期间暂不复制输入，只有透传时才填入原件。
    fn new(identity: &str) -> Self {
        Self {
            status: LongPageStatus::NotApplicable,
            pdf_bytes: Vec::new(),
            source_pdf_sha256: identity.into(),
            strategy: None,
            plan: None,
            source_image_bytes: None,
            source_page_size_pt: None,
            render_scale: None,
            protected_ranges: vec![],
            reason: None,
            page_mappings: vec![],
            source_page_count: None,
            output_page_count: None,
            vector_fallback_reason: None,
        }
    }
    /// 返回原件和可机器处理的不适用原因。
    fn skip(mut self, reason: &str) -> Self {
        self.reason = Some(reason.into());
        self
    }
}
struct Candidate<'a> {
    doc: &'a PdfDocument,
    reader: &'a Document,
    source: &'a Dictionary,
    index: usize,
    identity: &'a str,
    render_size: Size,
    size: Size,
    letterboxed: bool,
    o: LongPageOptions,
    l: Limits,
}
impl Candidate<'_> {
    /// 使用用户限制和单帧内存线中更小的值。
    fn budget(&self) -> usize {
        self.o.pagination.max_source_pixels.min(self.l.memory)
    }
}
/// 只读取文档和资源树，候选页返回空值，其他文档附原因和不变的 PDF 字节。
pub fn preflight_long_page_pdf(
    data: &[u8],
    o: LongPageOptions,
) -> Result<Option<PreparedLongPagePdf>> {
    preflight::run(data, o, Limits::default(), true)
}
/// 生成拆分页的原位替换文档及精确到点的页号映射。
pub fn prepare_long_page_pdf(data: &[u8], o: LongPageOptions) -> Result<PreparedLongPagePdf> {
    preflight::run(data, o, Limits::default(), false)?
        .ok_or_else(|| invalid("Missing PDF pagination result"))
}
#[cfg(feature = "validation")]
pub mod validation;
use preflight::{PageInput, as_dict, dict, field, layered, named, number, resolve};
/// 同一源文档的候选页必须全部通过检查才能替换原件。
fn assemble(
    doc: &PdfDocument,
    r: &Document,
    pages: &[PageInput],
    base: &PreparedLongPagePdf,
    o: LongPageOptions,
    l: Limits,
) -> Checked<PreparedLongPagePdf> {
    let mut output = base.clone();
    let mut reasons = vec![];
    let mut strategies = std::collections::BTreeSet::new();
    let mut writer = writer::Combined::new(r)?;
    for (index, page) in pages.iter().enumerate() {
        if page.long || page.letterboxed {
            let candidate = Candidate {
                doc,
                reader: r,
                source: &page.source,
                index,
                identity: &base.source_pdf_sha256,
                render_size: page.size,
                size: doc.page_size(index).map_err(read_error)?,
                letterboxed: page.letterboxed,
                o,
                l,
            };
            let mut part = candidate.prepare()?;
            if pages.len() == 1 {
                part.source_page_count = Some(1);
                part.output_page_count = Some(part.page_mappings.len().max(1));
                return Ok(part);
            }
            if let Some(reason) = part.vector_fallback_reason.take() {
                reasons.push(format!("page {index}: {reason}"))
            }
            if matches!(
                part.reason.as_deref(),
                Some("vector_split_unsupported" | "content_preflight_unsupported")
            ) {
                let mut failed = base.clone();
                failed.vector_fallback_reason = Some(reasons.join("; "));
                failed.reason = part.reason;
                return Ok(failed);
            }
            if part.status == LongPageStatus::Prepared {
                if output.page_mappings.len() + part.page_mappings.len() + pages.len() - index - 1
                    > o.pagination.max_pages
                {
                    return Err(limit("Combined PDF exceeds max_pages").into());
                }
                let strategy = part.strategy.ok_or(Structure)?;
                strategies.insert(strategy);
                writer.import(&part, &page.source)?;
                for mut m in part.page_mappings {
                    m.output_page_index = output.page_mappings.len();
                    output.page_mappings.push(m)
                }
                continue;
            }
        }
        writer.passthrough(&page.source)?;
        output.page_mappings.push(PagePaginationMapping {
            output_page_index: output.page_mappings.len(),
            source_page_index: index,
            slice_index: 0,
            source_y_range_pt: [0., page.size[1] * number(r, &page.source, b"UserUnit", 1.)?],
            strategy: PageStrategy::Passthrough,
        })
    }
    output.vector_fallback_reason = (!reasons.is_empty()).then(|| reasons.join("; "));
    if strategies.is_empty() {
        output.page_mappings.clear();
        return Ok(output.skip(if pages.iter().any(|p| p.long) {
            "no_safe_partition"
        } else {
            "not_long"
        }));
    }
    output.status = LongPageStatus::Prepared;
    output.output_page_count = Some(output.page_mappings.len());
    output.strategy = if strategies.len() == 1 {
        strategies.pop_first()
    } else {
        Some(PageStrategy::Mixed)
    };
    writer.layers()?;
    output.pdf_bytes = writer.finish()?;
    Ok(output)
}
mod budget;
mod prepare;
mod vector;
mod verify;
mod writer;
/// 为矢量策略保留可诊断的拒绝原因。
fn unsupported<T>(reason: &str) -> Checked<T> {
    Err(Unsupported(reason.into()))
}
