//! 分类用于宿主分支处理，协议只输出稳定的三项错误字段。
use serde::{Deserialize, Serialize};

pub type Result<T> = std::result::Result<T, DocumentError>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ErrorKind {
    #[default]
    Document,
    InvalidRequest,
    ResourceLimit,
    InvalidData,
    Io,
    AlreadyExists,
}

/// 兼容未携带 SDK 错误码的格式异常，并保留 MHTML 的可编程子类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatException {
    PdfiumError,
    ValidationError,
    LegacyOfficeMalformedError,
    LegacyOfficeEncryptedError,
    LegacyOfficeMissingPartError,
    LegacyOfficeResourceLimitError,
    LegacyOfficeImageLimitError,
    OfdParseError,
    OfdResourceLimitError,
    OfdEncryptedError,
    OdfParseError,
    OdfResourceLimitError,
    OdfEncryptedError,
    NotZipFile,
    UnrecognizedImageError,
    UnidentifiedImageError,
    ImagePaginationLimitError,
    RuntimeError,
    OverflowError,
    HtmlParseError,
    HtmlResourceLimitError,
    EpubParseError,
    EpubEncryptedError,
    EpubResourceLimitError,
    MhtmlParseError,
    MhtmlResourceLimitError,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error, Serialize)]
#[error("{message}")]
pub struct DocumentError {
    pub code: String,
    pub message: String,
    pub param: Option<String>,
    #[serde(skip)]
    pub kind: ErrorKind,
    #[serde(skip)]
    pub format: Option<FormatException>,
    #[serde(skip)]
    pub docx: Option<Box<DocxRenderError>>,
}

impl DocumentError {
    /// 与格式分析器绑定的精准异常。无原始错误码时仅附通用分类，读取方可匹配 format。
    pub fn format(kind: FormatException, message: impl Into<String>) -> Self {
        use FormatException::*;
        let mut error = match kind {
            PdfiumError => Self::new("pdfium_error", message, None),
            LegacyOfficeMalformedError => Self::new("malformed", message, None),
            LegacyOfficeEncryptedError => Self::new("encrypted", message, None),
            LegacyOfficeMissingPartError => Self::new("missing_part", message, None),
            LegacyOfficeResourceLimitError
            | LegacyOfficeImageLimitError
            | OfdResourceLimitError
            | OdfResourceLimitError => Self::limit(message, None),
            MhtmlParseError => Self::new("mhtml_invalid", message, None),
            MhtmlResourceLimitError | HtmlResourceLimitError | EpubResourceLimitError => {
                Self::limit(message, None)
            }
            _ => invalid(message),
        };
        error.format = Some(kind);
        error
    }

    /// 保留原始错误码、正文和可选参数，供 SDK 和命令行共用。
    pub fn new(code: impl Into<String>, message: impl Into<String>, param: Option<&str>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            param: param.map(str::to_owned),
            kind: ErrorKind::Document,
            format: None,
            docx: None,
        }
    }

    /// 标记无法执行的输入参数，区分文档自身的格式错误。
    pub fn request(
        code: impl Into<String>,
        message: impl Into<String>,
        param: Option<&str>,
    ) -> Self {
        Self {
            kind: ErrorKind::InvalidRequest,
            ..Self::new(code, message, param)
        }
    }

    /// 用统一错误码报告超过文档、页面或素材预算。
    pub fn limit(message: impl Into<String>, param: Option<&str>) -> Self {
        Self {
            kind: ErrorKind::ResourceLimit,
            ..Self::new("resource_limit", message, param)
        }
    }

    /// 标记禁止覆盖的文件冲突，保留冲突文件路径。
    pub fn exists(message: impl Into<String>) -> Self {
        Self {
            kind: ErrorKind::AlreadyExists,
            ..Self::new("file_exists", message, None)
        }
    }
}

/// 无专用错误码的协议值校验对应原库 ValueError。
pub fn invalid(message: impl Into<String>) -> DocumentError {
    DocumentError {
        kind: ErrorKind::InvalidData,
        ..DocumentError::new("invalid_data", message, None)
    }
}
impl From<std::io::Error> for DocumentError {
    /// 保持文件错误与数据错误的边界。
    fn from(error: std::io::Error) -> Self {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            return Self::exists(error.to_string());
        }
        Self {
            kind: ErrorKind::Io,
            ..Self::new("io_error", error.to_string(), None)
        }
    }
}
impl From<serde_json::Error> for DocumentError {
    /// 保留 JSON 语法或字段错误的位置。
    fn from(error: serde_json::Error) -> Self {
        invalid(error.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[derive(Hash)]
pub struct Diagnostic {
    pub code: String,
    pub message: String,
    #[serde(default)]
    pub page_index: Option<usize>,
}

impl Diagnostic {
    /// 创建可选定位到源页面的非致命诊断。
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        page_index: Option<usize>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            page_index,
        }
    }
}

/// Word 无法无损输出的内容位置。统一错误的线协议仍只含错误码、消息和参数。
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct DocxRenderError {
    pub message: String,
    pub page_idx: usize,
    pub block_index: Option<usize>,
    pub block_type: crate::BlockType,
}
impl DocxRenderError {
    /// 保留外层块的位置，即使失败来源是表格里的图形或子表。
    pub fn new(
        reason: &str,
        page_idx: usize,
        block_index: Option<usize>,
        block_type: crate::BlockType,
    ) -> Self {
        let index = block_index.map_or_else(|| "None".into(), |n| n.to_string());
        let message =
            format!("{reason} (page_idx={page_idx}, block_index={index}, block_type={block_type})");
        Self {
            message,
            page_idx,
            block_index,
            block_type,
        }
    }
}
impl From<DocxRenderError> for DocumentError {
    /// 所有导出入口都能从统一错误中恢复可编程的位置。
    fn from(error: DocxRenderError) -> Self {
        let mut out = Self::new("docx_render_error", &error.message, None);
        out.docx = Some(Box::new(error));
        out
    }
}
