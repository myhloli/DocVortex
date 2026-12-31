//! 分阶段 SDK，元数据、分析、语义后处理可以分别使用。
use super::{
    assets::{MaterializeOptions, materialize_owned_images},
    source::{PreparedSource, prepare},
    *,
};
use postprocess::model_json_to_middle_json;
use schema::Extensions;
use std::time::Instant;

#[derive(Debug, Default, Clone)]
pub struct MetadataOptions {
    pub file_suffix: Option<String>,
    pub source_context: Option<HtmlSourceContext>,
}
#[derive(Debug, Clone)]
pub struct ParseOptions {
    pub file_suffix: Option<String>,
    pub source_context: Option<HtmlSourceContext>,
    pub page_range: String,
    pub parse_mode: String,
    pub pdf_structure: String,
    pub keep_model_json: bool,
}
impl Default for ParseOptions {
    /// 默认分析完整文档，PDF 自动分类并优先使用可信原生结构。
    fn default() -> Self {
        Self {
            file_suffix: None,
            source_context: None,
            page_range: String::new(),
            parse_mode: "auto".into(),
            pdf_structure: "auto".into(),
            keep_model_json: false,
        }
    }
}
impl ParseOptions {
    /// 将判型提示与 HTML 来源上下文传递给只读属性路径。
    pub fn metadata_options(&self) -> MetadataOptions {
        MetadataOptions {
            file_suffix: self.file_suffix.clone(),
            source_context: self.source_context.clone(),
        }
    }
    /// 在访问输入之前校验枚举，遵循原版失败顺序。
    fn validate(&self) -> Result<()> {
        if !matches!(self.parse_mode.as_str(), "auto" | "txt" | "ocr") {
            return Err(DocumentError::request(
                "parse_mode_invalid",
                "parse_mode must be auto, txt, or ocr",
                Some("parse_mode"),
            ));
        }
        if !matches!(self.pdf_structure.as_str(), "auto" | "off") {
            return Err(DocumentError::request(
                "pdf_structure_invalid",
                "pdf_structure must be auto or off",
                Some("pdf_structure"),
            ));
        }
        Ok(())
    }
}
#[derive(Debug, Default, Clone)]
pub struct PostprocessOptions {
    pub assets: Option<AssetStore>,
    pub keep_model_json: bool,
}
#[derive(Debug, Clone)]
pub struct MetadataResult {
    pub metadata: DocumentMetadata,
    pub diagnostics: Vec<Diagnostic>,
    pub source_file_suffix: Option<String>,
}
#[derive(Debug, Clone)]
pub struct AnalysisResult {
    pub model_json: ModelJson,
    pub assets: AssetStore,
    pub diagnostics: Vec<Diagnostic>,
    pub elapsed_seconds: f64,
}
impl From<ModelJson> for AnalysisResult {
    /// 已有原始模型可直接进入后处理，无需伪造耗时或诊断。
    fn from(model_json: ModelJson) -> Self {
        Self {
            model_json,
            assets: AssetStore::new(),
            diagnostics: vec![],
            elapsed_seconds: 0.,
        }
    }
}
impl From<&ModelJson> for AnalysisResult {
    /// 允许调用方保留并复用自己的模型。
    fn from(model: &ModelJson) -> Self {
        model.clone().into()
    }
}
impl From<&AnalysisResult> for AnalysisResult {
    /// 复用现有分析及诊断，共享不可变素材字节。
    fn from(analysis: &AnalysisResult) -> Self {
        analysis.clone()
    }
}

/// 以宿主借出的句柄或当前作用域拥有的 PDFium 文档执行只读操作。
fn with_pdf<T>(
    input: &PreparedSource<'_>,
    metadata: bool,
    read: impl FnOnce(&PdfDocument) -> Result<T>,
) -> Result<T> {
    if let Some(doc) = input.document {
        return read(doc);
    }
    let owned = PdfDocument::open(input.data.as_ref()).map_err(|e| {
        let message = e.to_string();
        if metadata {
            DocumentError::new(
                "open_failed",
                format!("Cannot read document metadata: {message}"),
                None,
            )
        } else {
            DocumentError::format(schema::FormatException::PdfiumError, message)
        }
    })?;
    read(&owned)
}
/// 不启动正文模型，仅读取对应格式的声明属性与非致命警告。
fn properties(input: &PreparedSource<'_>) -> Result<(DocumentProperties, Vec<String>)> {
    use FileSuffix::*;
    match input.suffix {
        Ofd => ofd::read_ofd_properties(&input.data).map_err(metadata_failure),
        Odt | Odp | Ods => {
            office::read_odf_properties(&input.data, input.suffix).map_err(metadata_failure)
        }
        Rtf => office::read_rtf_properties(&input.data).map_err(metadata_failure),
        Doc | Ppt | Xls => {
            office::read_ole_properties(&input.data, input.suffix).map_err(metadata_failure)
        }
        Docx | Pptx | Xlsx => {
            office::read_ooxml_properties(&input.data, input.suffix).map_err(metadata_failure)
        }
        Tex => formats::tex::read_tex_properties(&input.data).map_err(metadata_failure),
        Epub => formats::epub::read_epub_properties(&input.data).map_err(metadata_failure),
        Mhtml => formats::mhtml::MhtmlArchive::new(&input.data, input.context.as_ref())
            .and_then(|archive| formats::html::read_archive_properties(&archive))
            .map_err(metadata_failure),
        Html => formats::html::read_html_properties(&input.data, input.context.as_ref())
            .map_err(metadata_failure),
        Csv | Tsv => Ok((
            DocumentProperties {
                page_count: Some(1),
                page_count_kind: Some(PageCountKind::Logical),
                ..Default::default()
            },
            vec![],
        )),
        Pages | Key | Numbers => {
            let (_, index) = formats::iwa::open(&input.data, input.suffix, true)?;
            Ok((formats::iwa::properties(&index), vec![]))
        }
        Pdf => with_pdf(input, true, |doc| {
            Ok(crate::pdf_metadata::read_pdf_properties(doc))
        }),
    }
}
/// 将可选属性错误转换为独立、有序的非致命诊断。
fn warnings(messages: Vec<String>) -> Vec<Diagnostic> {
    messages
        .into_iter()
        .map(|s| Diagnostic::new("read_metadata_failed", s, None))
        .collect()
}
/// 提取完整源文档的属性，忽略正文选页、分类和渲染逻辑。
pub fn extract_metadata<'a>(
    source: impl Into<Source<'a>>,
    options: MetadataOptions,
) -> Result<MetadataResult> {
    metadata_using(source.into(), options, properties)
}
/// 将属性读取和结果组装分开，读取器返回的警告与属性按同一顺序保留。
pub fn metadata_using(
    source: Source<'_>,
    options: MetadataOptions,
    read: impl FnOnce(&PreparedSource<'_>) -> Result<(DocumentProperties, Vec<String>)>,
) -> Result<MetadataResult> {
    if let Source::Path(path) = &source {
        let original = detection::source_file_suffix(Some(path));
        if let Some(kind) =
            source::ooxml_suffix(options.file_suffix.as_deref(), original.as_deref())
        {
            let file = std::fs::File::open(path).map_err(|e| source::metadata_io(path, e))?;
            let suffix = kind.parse()?;
            let (props, messages) =
                office::read_ooxml_file_properties(file, suffix).map_err(metadata_failure)?;
            return Ok(MetadataResult {
                metadata: DocumentMetadata::new(suffix, Some(props)),
                diagnostics: warnings(messages),
                source_file_suffix: original,
            });
        }
    }
    let input = prepare(
        source,
        options.file_suffix.as_deref(),
        options.source_context.as_ref(),
        "",
        true,
    )?;
    let (props, messages) = read(&input)?;
    Ok(MetadataResult {
        metadata: DocumentMetadata::new(input.suffix, Some(props)),
        diagnostics: warnings(messages),
        source_file_suffix: input.original_suffix,
    })
}
/// 生成原版明确的 OCR 不支持错误，保留调用方迁移提示。
pub(super) fn ocr_error() -> DocumentError {
    DocumentError::new(
        "pdf_ocr_unsupported",
        "PDF OCR is not supported by DocVortex. Please download and install MinerU to process this document: https://github.com/opendatalab/MinerU",
        None,
    )
}
/// 运行原生分析，返回原始模型、素材、耗时和诊断。
pub fn analyze<'a>(source: impl Into<Source<'a>>, options: ParseOptions) -> Result<AnalysisResult> {
    analyze_using(source.into(), options, properties)
}
/// 单独读取属性的格式只允许略过普通属性错误。正文仍独立验证容器，资源拒绝优先于正文分派。
pub fn analyze_using(
    source: Source<'_>,
    options: ParseOptions,
    read: impl FnOnce(&PreparedSource<'_>) -> Result<(DocumentProperties, Vec<String>)>,
) -> Result<AnalysisResult> {
    options.validate()?;
    let start = Instant::now();
    let input = prepare(
        source,
        options.file_suffix.as_deref(),
        options.source_context.as_ref(),
        &options.page_range,
        false,
    )?;
    if input.suffix != FileSuffix::Pdf {
        if options.pdf_structure != "auto" {
            return Err(DocumentError::request(
                "pdf_structure_invalid",
                "pdf_structure is supported only for PDF",
                Some("pdf_structure"),
            ));
        }
        if options.parse_mode != "auto" {
            return Err(DocumentError::request(
                "parse_mode_invalid",
                "Explicit parse modes are supported only for PDF",
                Some("parse_mode"),
            ));
        }
    }
    let mut extensions = Extensions::new();
    use FileSuffix::*;
    let (pages, props, diagnostics) = match input.suffix {
        Pdf => {
            return with_pdf(&input, false, |doc| {
                crate::pdf_analysis::analyze(doc, &input, &options, start)
            });
        }
        Pages | Key | Numbers | Mhtml | Tex => {
            let (pages, props, diagnostics) = match input.suffix {
                Tex => formats::tex::convert_tex(&input.data)?,
                Mhtml => formats::html::analyze_archive(&input.data, input.context.as_ref())?,
                _ => office::iwork::convert_iwork(&input.data, input.suffix)?,
            };
            (pages, Some(props), diagnostics)
        }
        Epub | Html => {
            let (pages, props, messages) = if input.suffix == Html {
                formats::html::analyze(&input.data, input.context.as_ref())?
            } else {
                formats::epub::analyze(&input.data)?
            };
            (pages, Some(props), warnings(messages))
        }
        suffix => {
            let (props, mut diagnostics) = match read(&input) {
                Ok((props, messages)) => (Some(props), warnings(messages)),
                Err(e) if e.code == "resource_limit" => return Err(e),
                Err(e) => (None, vec![Diagnostic::new(e.code, e.message, None)]),
            };
            let data = &input.data;
            let pages = match suffix {
                Ofd => {
                    let mut model = ofd::OfdModel::default();
                    let pages = model.predict(data)?;
                    diagnostics.extend(model.diagnostics);
                    pages
                }
                Docx => office::DocxModel.predict(data)?,
                Pptx => office::PptxModel.predict(data)?,
                Xlsx => office::XlsxModel.predict(data)?,
                Xls => office::XlsModel.predict(data)?,
                Ppt => office::PptModel.predict(data)?,
                Doc => office::DocModel.predict(data)?,
                Rtf => office::RtfModel.predict(data)?,
                Odt => office::OdtModel.predict(data)?,
                Ods => office::OdsModel.predict(data)?,
                Odp => office::OdpModel.predict(data)?,
                Csv | Tsv => formats::csv::convert_csv(data, suffix == Tsv)?,
                Pdf | Pages | Key | Numbers | Mhtml | Tex | Epub | Html => {
                    unreachable!("dedicated reader")
                }
            };
            (pages, props, diagnostics)
        }
    };
    if let Some(name) = input.original_suffix {
        extensions.insert("source_file_suffix".into(), name.into());
    }
    let model_json = ModelJson::new(
        DocumentMetadata::new(input.suffix, props),
        pages,
        vec![],
        extensions,
    )?;
    Ok(AnalysisResult {
        model_json,
        assets: AssetStore::new(),
        diagnostics,
        elapsed_seconds: start.elapsed().as_secs_f64(),
    })
}
/// 完成语义归组、损坏选页占位和素材物化。返回值完全拥有其资源。
pub fn postprocess_document(
    analysis: impl Into<AnalysisResult>,
    options: PostprocessOptions,
) -> Result<DocumentResult> {
    let AnalysisResult {
        model_json,
        diagnostics,
        assets,
        ..
    } = analysis.into();
    let mut middle = model_json_to_middle_json(&model_json)?;
    if !model_json.page_index_map.is_empty() {
        for d in &diagnostics {
            if d.code == "broken_page"
                && let Some(i) = d.page_index
                && let Err(pos) = middle.pages.binary_search_by_key(&i, |p| p.page_idx)
            {
                middle.pages.insert(pos, PageInfo::new(i, vec![])?)
            }
        }
    }
    let (middle_json, assets) = materialize_owned_images(
        middle,
        options.assets.unwrap_or(assets),
        MaterializeOptions::default(),
    )?;
    Ok(DocumentResult {
        middle_json,
        assets,
        model_json: options.keep_model_json.then_some(model_json),
        diagnostics,
    })
}
/// 解析文档，默认不保留中间分析模型。
pub fn parse<'a>(source: impl Into<Source<'a>>, options: ParseOptions) -> Result<DocumentResult> {
    let keep_model_json = options.keep_model_json;
    postprocess_document(
        analyze(source, options)?,
        PostprocessOptions {
            keep_model_json,
            ..Default::default()
        },
    )
}

/// 属性入口将格式内部解码错误包装为打开失败，保留稳定 SDK 错误和归档预算语义。
fn metadata_failure(e: DocumentError) -> DocumentError {
    use schema::FormatException::{MhtmlParseError, MhtmlResourceLimitError};
    if matches!(e.format, Some(MhtmlParseError | MhtmlResourceLimitError))
        || (e.format.is_none() && e.kind != ErrorKind::InvalidData)
    {
        e
    } else {
        DocumentError::new(
            "open_failed",
            format!("Cannot read document metadata: {e}"),
            None,
        )
    }
}
