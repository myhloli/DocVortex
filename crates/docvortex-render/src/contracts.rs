//! 导出格式、宿主回调及每种格式的独立参数。
use chrono::{DateTime, Datelike, FixedOffset};
use docvortex_schema::{Block, DocumentError, Result, invalid};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::LazyLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderFormat {
    #[default]
    Markdown,
    Html,
    Latex,
    Docx,
    Epub,
    StructuredContent,
    Pdf,
}
impl RenderFormat {
    pub const ALL: [Self; 7] = [
        Self::Markdown,
        Self::Html,
        Self::Latex,
        Self::Docx,
        Self::Epub,
        Self::StructuredContent,
        Self::Pdf,
    ];
    /// 返回稳定的调用协议名称，可与命令行共享。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Html => "html",
            Self::Latex => "latex",
            Self::Docx => "docx",
            Self::Epub => "epub",
            Self::StructuredContent => "structured_content",
            Self::Pdf => "pdf",
        }
    }
    /// 对每个格式返回与原版一致的 MIME 类型。
    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Markdown => "text/markdown",
            Self::Html => "text/html",
            Self::Latex => "application/x-tex",
            Self::Docx => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            Self::Epub => "application/epub+zip",
            Self::Pdf => "application/pdf",
            Self::StructuredContent => "application/json",
        }
    }
    /// 包内携带资源的格式不另行写出图片目录。
    pub const fn packaged(self) -> bool {
        matches!(self, Self::Docx | Self::Epub | Self::Pdf)
    }
}
impl std::fmt::Display for RenderFormat {
    /// 按线格式打印，避免调试表示泄露到文件名和日志。
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}
impl std::str::FromStr for RenderFormat {
    type Err = DocumentError;
    /// 只接受公开格式名，不按文件扩展名隐式替换。
    fn from_str(s: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|x| x.as_str() == s)
            .ok_or_else(|| invalid(format!("'{s}' is not a valid RenderFormat")))
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderMode {
    #[default]
    Default,
    Full,
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PdfLayout {
    #[default]
    Auto,
    Original,
    Reflow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "DelimiterPair")]
pub struct LatexDelimiterConfig {
    left: String,
    right: String,
}
impl LatexDelimiterConfig {
    /// 成对校验定界符，空串不能表示公式边界。
    pub fn new(left: impl Into<String>, right: impl Into<String>) -> Result<Self> {
        let (left, right) = (left.into(), right.into());
        if left.is_empty() || right.is_empty() {
            return Err(invalid("LaTeX delimiters must be non-empty"));
        }
        Ok(Self { left, right })
    }
    /// 获得左定界符。
    pub fn left(&self) -> &str {
        &self.left
    }
    /// 获得右定界符。
    pub fn right(&self) -> &str {
        &self.right
    }
    /// 将数学源码作为一个完整公式包裹。
    pub fn wrap(&self, math: &str) -> String {
        format!("{}{math}{}", self.left, self.right)
    }
}
#[derive(Deserialize)]
struct DelimiterPair {
    left: String,
    right: String,
}
impl TryFrom<DelimiterPair> for LatexDelimiterConfig {
    type Error = DocumentError;
    /// 反序列化走相同的非空校验路径。
    fn try_from(pair: DelimiterPair) -> Result<Self> {
        Self::new(pair.left, pair.right)
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LatexDelimitersConfig {
    pub display: LatexDelimiterConfig,
    pub inline: LatexDelimiterConfig,
}
impl Default for LatexDelimitersConfig {
    /// 默认使用双美元符和单美元符。
    fn default() -> Self {
        Self {
            display: LatexDelimiterConfig::new("$$", "$$").unwrap(),
            inline: LatexDelimiterConfig::new("$", "$").unwrap(),
        }
    }
}
pub type AssetResolver<'a> = dyn Fn(&str) -> Result<Vec<u8>> + 'a;
pub type ImageRenderer<'a> = dyn Fn(&Block) -> Result<String> + 'a;

#[derive(Clone, Default)]
pub struct MarkdownRenderOptions<'a> {
    pub latex_delimiters: LatexDelimitersConfig,
    pub mode: RenderMode,
    pub asset_base_url: String,
    pub image_renderer: Option<&'a ImageRenderer<'a>>,
}
#[derive(Debug, Clone)]
pub struct HtmlRenderOptions {
    pub mode: RenderMode,
    pub asset_base_url: String,
    pub standalone: bool,
    pub document_title: Option<String>,
    pub include_source_map: bool,
}
impl Default for HtmlRenderOptions {
    /// 默认输出独立 HTML 页面，来源映射由调用方显式启用。
    fn default() -> Self {
        Self {
            mode: RenderMode::Default,
            asset_base_url: String::new(),
            standalone: true,
            document_title: None,
            include_source_map: false,
        }
    }
}
#[derive(Debug, Clone, Default)]
pub struct StructuredContentRenderOptions {
    pub latex_delimiters: LatexDelimitersConfig,
    pub asset_base_url: String,
}
#[derive(Debug, Clone, Default)]
pub struct LatexRenderOptions {
    pub asset_base_path: String,
    pub document_title: Option<String>,
}
#[derive(Clone, Default)]
pub struct DocxRenderOptions<'a> {
    pub asset_resolver: Option<&'a AssetResolver<'a>>,
}
#[derive(Clone, Default)]
pub struct PdfRenderOptions<'a> {
    pub asset_resolver: Option<&'a AssetResolver<'a>>,
    pub document_title: Option<String>,
    pub layout: PdfLayout,
}
#[derive(Clone)]
pub struct EpubRenderOptions<'a> {
    pub title: Option<String>,
    pub authors: Vec<String>,
    pub language: String,
    pub identifier: Option<String>,
    pub modified_at: Option<DateTime<FixedOffset>>,
    pub asset_resolver: Option<&'a AssetResolver<'a>>,
}
impl Default for EpubRenderOptions<'_> {
    /// 缺省语言使用 und，其余可选元数据在渲染时根据源属性解析。
    fn default() -> Self {
        Self {
            title: None,
            authors: vec![],
            language: "und".into(),
            identifier: None,
            modified_at: None,
            asset_resolver: None,
        }
    }
}
impl EpubRenderOptions<'_> {
    /// 校验可见元数据、语言标签和时区日期的四位年份。
    pub fn validate(&self) -> Result<()> {
        static LANGUAGE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^(?:[a-z]{2,8}|und)(?:-[a-z0-9]{1,8})*$").unwrap());
        if self.title.as_ref().is_some_and(|s| s.trim().is_empty()) {
            return Err(invalid("title must be a non-empty string or None"));
        }
        if self.authors.iter().any(|s| s.trim().is_empty()) {
            return Err(invalid("authors must be a tuple of non-empty strings"));
        }
        if !LANGUAGE.is_match(self.language.trim()) {
            return Err(invalid("language must be a supported BCP 47 language tag"));
        }
        if self
            .identifier
            .as_ref()
            .is_some_and(|s| s.trim().is_empty())
        {
            return Err(invalid("identifier must be a non-empty string or None"));
        }
        if self
            .modified_at
            .is_some_and(|t| !(1000..=9999).contains(&t.year()))
        {
            return Err(invalid("modified_at year must use four digits"));
        }
        Ok(())
    }
}
#[derive(Clone)]
pub enum RenderOptions<'a> {
    Markdown(MarkdownRenderOptions<'a>),
    Html(HtmlRenderOptions),
    StructuredContent(StructuredContentRenderOptions),
    Latex(LatexRenderOptions),
    Docx(DocxRenderOptions<'a>),
    Epub(EpubRenderOptions<'a>),
    Pdf(PdfRenderOptions<'a>),
}
impl RenderOptions<'_> {
    /// 选项类型本身表达格式，统一入口据此校验调用方的目标格式。
    pub fn format(&self) -> RenderFormat {
        match self {
            Self::Markdown(_) => RenderFormat::Markdown,
            Self::Html(_) => RenderFormat::Html,
            Self::Latex(_) => RenderFormat::Latex,
            Self::Docx(_) => RenderFormat::Docx,
            Self::Epub(_) => RenderFormat::Epub,
            Self::StructuredContent(_) => RenderFormat::StructuredContent,
            Self::Pdf(_) => RenderFormat::Pdf,
        }
    }
}
#[derive(Debug, Clone, PartialEq)]
pub enum RenderOutput {
    Text(String),
    Bytes(Vec<u8>),
    Structured(serde_json::Value),
}
impl RenderOutput {
    /// 结构化内容按双空格缩进编码，其余格式不添加换行和 BOM。
    pub fn into_bytes(self) -> Result<Vec<u8>> {
        match self {
            Self::Text(s) => Ok(s.into_bytes()),
            Self::Bytes(v) => Ok(v),
            Self::Structured(v) => docvortex_schema::json_bytes(&v, Some(2)),
        }
    }
}

impl RenderFormat {
    /// 为未提供选项的调用者构造目标格式的缺省配置。
    pub fn default_options(self) -> RenderOptions<'static> {
        match self {
            Self::Markdown => RenderOptions::Markdown(Default::default()),
            Self::Html => RenderOptions::Html(Default::default()),
            Self::StructuredContent => RenderOptions::StructuredContent(Default::default()),
            Self::Latex => RenderOptions::Latex(Default::default()),
            Self::Docx => RenderOptions::Docx(Default::default()),
            Self::Epub => RenderOptions::Epub(Default::default()),
            Self::Pdf => RenderOptions::Pdf(Default::default()),
        }
    }
    /// 参数类型错误时给出调用方应该使用的配置名。
    pub(crate) const fn options_name(self) -> &'static str {
        match self {
            Self::Markdown => "MarkdownRenderOptions",
            Self::Html => "HtmlRenderOptions",
            Self::StructuredContent => "StructuredContentRenderOptions",
            Self::Latex => "LatexRenderOptions",
            Self::Docx => "DocxRenderOptions",
            Self::Epub => "EpubRenderOptions",
            Self::Pdf => "PdfRenderOptions",
        }
    }
}
