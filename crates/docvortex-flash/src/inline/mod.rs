//! Hybrid TXT 公共证据。所有偏移量以 Unicode 标量计，物理字形保留来源索引。
use super::*;
use docvortex_pdf::{
    Orientation, PdfDrawingLine, PdfLinkAnnotation, PdfPage, PdfPageSnapshot, PdfPageVectorGeometry,
};
use docvortex_schema::InlineStyle as Style;
use std::borrow::Cow;
pub(crate) mod detection;
pub(crate) use detection::{normalize, ordered};
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfTextLine {
    pub bbox: Box4,
    pub angle: i32,
    pub text: String,
    pub chars: Vec<Char>,
    pub row_index: Option<usize>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfTextStyleRange {
    pub start: usize,
    pub end: usize,
    pub styles: Vec<Style>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfTextStyleLine {
    pub bbox: Box4,
    pub text: String,
    pub style_ranges: Vec<PdfTextStyleRange>,
    pub source_index: i64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfTextLinkRange {
    pub start: usize,
    pub end: usize,
    pub target: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfTextLinkLine {
    pub bbox: Box4,
    pub text: String,
    pub link_ranges: Vec<PdfTextLinkRange>,
    pub source_index: i64,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfTextScriptRange {
    pub start: usize,
    pub end: usize,
    pub style: Style,
    pub bbox: Box4,
    pub stable_body_count: usize,
    pub formula_region: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfTextScriptLine {
    pub bbox: Box4,
    pub text: String,
    pub script_ranges: Vec<PdfTextScriptRange>,
    pub source_index: i64,
    pub angle: i32,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PdfTextEvidence {
    pub page_size: Size,
    pub geometry: Option<PdfPageTextGeometry>,
    pub styles: Vec<PdfTextStyleLine>,
    pub links: Vec<PdfTextLinkLine>,
    pub scripts: Vec<PdfTextScriptLine>,
    pub lines: Vec<PdfTextLine>,
    pub vector_geometry: Option<PdfPageVectorGeometry>,
}
#[derive(Clone)]
pub struct TextEvidenceOptions<'a> {
    pub geometry: Option<&'a PdfPageTextGeometry>,
    pub vector_geometry: Option<&'a PdfPageVectorGeometry>,
    pub snapshot: Option<&'a PdfPageSnapshot>,
    pub supported_angles: &'a [f64],
    pub table_regions: &'a [Box4],
    pub excluded_script_regions: &'a [Box4],
    pub include_lines: bool,
}
impl Default for TextEvidenceOptions<'_> {
    /// 默认只识别水平方向，不为调用方保留中间视觉行和矢量对象。
    fn default() -> Self {
        Self {
            geometry: None,
            vector_geometry: None,
            snapshot: None,
            supported_angles: &[0.],
            table_regions: &[],
            excluded_script_regions: &[],
            include_lines: false,
        }
    }
}
pub(crate) mod roles;
pub(crate) mod tokens;
/// 准备可供多次写回的页面文字证据，显式几何与完整快照不能混用。
pub fn prepare_text_evidence(
    page: &PdfPage<'_>,
    opts: TextEvidenceOptions<'_>,
) -> Result<PdfTextEvidence> {
    let s = opts.snapshot;
    if let Some(s) = s {
        if opts.geometry.is_some() || opts.vector_geometry.is_some() {
            return Err(invalid(
                "snapshot cannot be combined with explicit geometry",
            ));
        }
        s.validate_page(page)?;
    }
    let size = s.map_or_else(|| page.size(), |s| s.page_size);
    let rotation = s.map_or_else(|| page.rotation(), |s| s.rotation);
    let g = match (s, opts.geometry) {
        (Some(s), _) => s.text_geometry(),
        (_, Some(g)) => g.clone(),
        _ => page.get_chars_with_geometry(false)?,
    };
    let vector = s
        .map(PdfPageSnapshot::vector_geometry)
        .or(opts.vector_geometry);
    let drawing;
    let annotations;
    let drawings = if let Some(v) = vector {
        &v.drawing_lines
    } else {
        drawing = page.get_drawing_lines()?;
        &drawing
    };
    let labels = if let Some(s) = s {
        s.link_annotations()
    } else {
        annotations = page.get_link_annotations()?;
        &annotations
    };
    prepare_text_from_geometry(
        TextPageGeometry {
            size,
            rotation,
            geometry: g,
            drawings,
            labels,
            vector,
            from_snapshot: s.is_some(),
        },
        opts,
    )
}

/// 已取得所有原语的宿主可以复用独立快照，避免为已关闭的文档重新打开页面。
pub struct TextPageGeometry<'a> {
    pub size: Size,
    pub rotation: i32,
    pub geometry: PdfPageTextGeometry,
    pub drawings: &'a [PdfDrawingLine],
    pub labels: &'a [PdfLinkAnnotation],
    pub vector: Option<&'a PdfPageVectorGeometry>,
    pub from_snapshot: bool,
}

/// 按同一套行、链接、样式及上下标规则处理已物化的页面。
pub fn prepare_text_from_geometry(
    page: TextPageGeometry<'_>,
    opts: TextEvidenceOptions<'_>,
) -> Result<PdfTextEvidence> {
    let TextPageGeometry {
        size,
        rotation,
        geometry: g,
        drawings,
        labels,
        vector,
        from_snapshot,
    } = page;
    let items = lines::build(
        &g.chars,
        size,
        rotation,
        opts.supported_angles,
        from_snapshot,
    )?;
    let styles = detection::styles(&items, drawings)?;
    let links = detection::links(&items, labels);
    let lines = if opts.include_lines {
        items
            .iter()
            .map(|l| PdfTextLine {
                bbox: l.bbox,
                text: l.text.clone(),
                chars: l.chars.clone(),
                angle: l.angle,
                row_index: l.visual_row_id,
            })
            .collect()
    } else {
        vec![]
    };
    let merged = merge_text_line_clusters(items, size, opts.table_regions)?;
    let scripts = roles::detect(&merged, size, &g, drawings, opts.excluded_script_regions)?;
    Ok(PdfTextEvidence {
        page_size: size,
        geometry: Some(g),
        styles,
        links,
        scripts,
        lines,
        vector_geometry: vector.filter(|_| opts.include_lines).cloned(),
    })
}
mod apply;
mod intervals;
mod matching;
pub use apply::apply_text_evidence;
/// 只有显式拥有原生脚标标签的块可将成对标记转换为样式。
pub const PDF_NATIVE_SCRIPT_MARKUP_KEY: &str = "_pdf_native_script_markup";
pub use apply::{PdfTextSpacingLine, apply_spacing_lines, prepare_spacing_lines};
