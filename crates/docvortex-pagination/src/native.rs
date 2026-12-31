//! PDF 适配共用的单图读取与冻结计划构造，不引入 PDFium。
use super::*;
use lopdf::{Dictionary, Document};

/// 结合页面旋转判断带留白的单图页是否值得进一步解析。
pub fn long_image(
    doc: &Document,
    d: &Dictionary,
    rotation: i32,
    o: &ImagePaginationOptions,
) -> bool {
    single::long_image(doc, d, rotation, o)
}

pub struct EmbeddedPage {
    pub image: Vec<u8>,
    pub matrix: [f64; 6],
    pub rendered: PreparedImagePdf,
}

/// 读取并规划独占页面的图像；绘图方式不受支持时交给矢量或栅格策略。
pub fn extract_page(
    doc: &Document,
    page: &Dictionary,
    o: ImagePaginationOptions,
    letterboxed: bool,
) -> Result<Option<EmbeddedPage>> {
    let l = Limits::default();
    match single::extract(doc, page, &o, &l, true, letterboxed) {
        Ok((image, matrix, intent)) => {
            let rendered = l.prepare(&image, Some(o), &intent, false)?;
            Ok(Some(EmbeddedPage {
                image,
                matrix,
                rendered,
            }))
        }
        Err(single::Refusal::Skip(_)) => Ok(None),
        Err(single::Refusal::Fail(e)) => Err(e),
    }
}

/// 拼接页保留 PDF 身份和原始切点；该计划没有可独立重放的源位图。
pub fn stitched(
    identity: &str,
    width_px: usize,
    height_px: usize,
    cuts: Vec<usize>,
    options: ImagePaginationOptions,
) -> Result<ImagePaginationPlan> {
    let plan = ImagePaginationPlan {
        source_sha256: identity.into(),
        normalized_sha256: identity.into(),
        width_px,
        height_px,
        cuts,
        options,
        status: PaginationStatus::Partitioned,
        diagnostics: vec![PaginationDiagnostic::new(
            "stitched_form_pages",
            "按拼接的原始页面边界分页",
            None,
        )],
        source_mode: "PDF".into(),
        source_orientation: 1,
        schema_version: 1,
        algorithm_version: "pdf-vector-pagination-v1".into(),
        pixel_encoding: PixelEncoding::FlateRgb,
        normalized_icc_sha256: None,
        axis: Axis::Y,
        omitted: vec![],
    };
    plan.validate()?;
    Ok(plan)
}

/// 对已通过字节和几何校验的源 RGB 复用图片分页写入器。
pub fn write_rgb(rgb: &[u8], plan: &ImagePaginationPlan) -> Result<Vec<u8>> {
    plan.validate()?;
    pdf::encode(rgb, plan, None, None, true)
}

/// 长页内容流复用单图的有界 Flate 解码，检测截断和多余尾部。
pub fn inflate(bytes: &[u8], max: usize) -> Result<Vec<u8>> {
    single::inflate(bytes, max).map_err(|e| match e {
        single::Refusal::Fail(e) => e,
        single::Refusal::Skip(s) => invalid(s),
    })
}
