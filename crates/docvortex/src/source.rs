//! 统一来源解析和所有权。字节输入按需借用，调用方的 PDF 文档不会被关闭。
use crate::{
    DocumentError, FileSuffix, HtmlSourceContext, PdfDocument, Result, detection::*,
    page_range::normalize_page_range_input,
};
use std::{
    borrow::Cow,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};
use url::Url;

pub enum Source<'a> {
    Path(Cow<'a, Path>),
    Bytes(Cow<'a, [u8]>),
    Pdf(&'a PdfDocument),
}
impl<'a> From<&'a Path> for Source<'a> {
    /// 借用已有路径，解析时再打开文件。
    fn from(path: &'a Path) -> Self {
        Self::Path(Cow::Borrowed(path))
    }
}
impl<'a> From<&'a PathBuf> for Source<'a> {
    /// 接受宿主保留的路径缓冲区。
    fn from(path: &'a PathBuf) -> Self {
        path.as_path().into()
    }
}
impl From<PathBuf> for Source<'_> {
    /// 转移路径所有权，不复制路径。
    fn from(path: PathBuf) -> Self {
        Self::Path(Cow::Owned(path))
    }
}
impl<'a> From<&'a str> for Source<'a> {
    /// 字符串按文件路径解释。
    fn from(path: &'a str) -> Self {
        Path::new(path).into()
    }
}
impl<'a> From<&'a String> for Source<'a> {
    /// 字符串引用按路径解释，保留借用生命周期。
    fn from(path: &'a String) -> Self {
        path.as_str().into()
    }
}
impl From<String> for Source<'_> {
    /// 接收动态构造的文件名。
    fn from(path: String) -> Self {
        PathBuf::from(path).into()
    }
}
impl<'a> From<&'a [u8]> for Source<'a> {
    /// 借用内存文档，不推测来源文件名。
    fn from(bytes: &'a [u8]) -> Self {
        Self::Bytes(Cow::Borrowed(bytes))
    }
}
impl<'a, const N: usize> From<&'a [u8; N]> for Source<'a> {
    /// 支持字节字面量和编译时嵌入的样本。
    fn from(bytes: &'a [u8; N]) -> Self {
        bytes.as_slice().into()
    }
}
impl<'a> From<&'a Vec<u8>> for Source<'a> {
    /// 对保留所有权的缓冲区使用切片。
    fn from(bytes: &'a Vec<u8>) -> Self {
        bytes.as_slice().into()
    }
}
impl From<Vec<u8>> for Source<'_> {
    /// 允许调用方转移源缓冲区。
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(Cow::Owned(bytes))
    }
}
impl<'a> From<&'a PdfDocument> for Source<'a> {
    /// 调用方保留原生 PDF 句柄的所有权。
    fn from(doc: &'a PdfDocument) -> Self {
        Self::Pdf(doc)
    }
}
pub struct PreparedSource<'a> {
    pub data: Cow<'a, [u8]>,
    pub suffix: FileSuffix,
    pub original_suffix: Option<String>,
    pub context: Option<HtmlSourceContext>,
    pub document: Option<&'a PdfDocument>,
    pub page_range: String,
}
const METADATA_LIMIT: usize = 512 * 1024 * 1024;

/// 显式 WPS 别名也必须核对容器身份。缺省提示才使用内容识别。
pub fn resolve_input_suffix(
    data: &[u8],
    path: Option<&Path>,
    hint: Option<&str>,
) -> Result<FileSuffix> {
    let value = match hint.filter(|x| !x.is_empty()) {
        Some(wps) if wps_types(wps).is_some() => guess_wps_suffix(data, wps)?,
        Some(explicit) => explicit.to_owned(),
        None => guess_suffix_by_bytes(data, path)?,
    };
    value.parse().map_err(|_| {
        DocumentError::request(
            "file_type_unsupported",
            format!("Unsupported native input format: {value}"),
            Some("file_suffix"),
        )
    })
}
/// 元数据读取单独限制输入量。测试可以收紧阈值，正式构建为固定上限。
fn metadata_limit() -> usize {
    docvortex_formats::limit("metadata._METADATA_INPUT_LIMIT", METADATA_LIMIT)
}
/// 保留系统错误编号、操作系统文案和调用方传入的原始路径。
pub(super) fn metadata_io(path: &Path, e: std::io::Error) -> DocumentError {
    let mut message = e.to_string();
    if let Some(code) = e.raw_os_error() {
        let file = docvortex_common::unicode::repr(&path.to_string_lossy());
        let detail = message
            .strip_suffix(&format!(" (os error {code})"))
            .unwrap_or(&message);
        message = format!("[Errno {code}] {detail}: {file}");
    }
    DocumentError::new(
        "open_failed",
        format!("Cannot read document metadata: {message}"),
        None,
    )
}
/// 先采用显式类型提示，再取原始路径扩展名，只有 OOXML 属性支持文件分块读取。
pub(super) fn ooxml_suffix<'a>(
    hint: Option<&'a str>,
    extension: Option<&'a str>,
) -> Option<&'a str> {
    hint.filter(|s| !s.is_empty())
        .or(extension)
        .filter(|s| matches!(*s, "docx" | "pptx" | "xlsx"))
}
/// 属性读取与正文解析分开处理文件打开错误和输入上限。
fn read_file(path: &Path, limited: bool) -> std::io::Result<Vec<u8>> {
    if !limited {
        return fs::read(path);
    }
    let mut data = vec![];
    File::open(path)?
        .take(metadata_limit() as u64 + 1)
        .read_to_end(&mut data)?;
    Ok(data)
}
/// 完整来源 URI 决定 HTML 锚点。Unix 路径与原版一致，只保留斜杠和未保留字符。
fn local_source_uri(absolute: &Path) -> Option<String> {
    if cfg!(unix) {
        use percent_encoding::{NON_ALPHANUMERIC, percent_encode};
        const ESCAPE: &percent_encoding::AsciiSet = &NON_ALPHANUMERIC
            .remove(b'/')
            .remove(b'-')
            .remove(b'.')
            .remove(b'_')
            .remove(b'~');
        let path = percent_encode(absolute.as_os_str().as_encoded_bytes(), ESCAPE);
        Some(format!("file://{path}"))
    } else {
        Url::from_file_path(absolute).ok().map(Into::into)
    }
}
/// 解析来源语义，只在 HTML 路径输入且没有显式上下文时构造本地资源根。
pub fn prepare<'a>(
    source: Source<'a>,
    hint: Option<&str>,
    context: Option<&HtmlSourceContext>,
    page_range: &str,
    metadata: bool,
) -> Result<PreparedSource<'a>> {
    let mut context = context.cloned();
    let (data, path, document, forced) = match source {
        Source::Path(path) => {
            let extension = source_file_suffix(Some(&path));
            if !metadata
                && matches!(extension.as_deref(), Some("pages" | "numbers" | "key"))
                && path.is_dir()
            {
                return Err(DocumentError::request(
                    "file_type_unsupported",
                    "Save the iWork package as a single file before parsing",
                    None,
                ));
            }
            let ooxml = ooxml_suffix(hint, extension.as_deref()).filter(|_| metadata);
            let bytes = read_file(&path, metadata && ooxml.is_none()).map_err(|e| {
                if metadata {
                    metadata_io(&path, e)
                } else {
                    e.into()
                }
            })?;
            (
                Cow::Owned(bytes),
                Some(path),
                None,
                ooxml.map(str::to_owned),
            )
        }
        Source::Bytes(bytes) => (bytes, None, None, None),
        Source::Pdf(doc) => (
            Cow::Borrowed(doc.bytes()),
            None,
            Some(doc),
            Some("pdf".to_string()),
        ),
    };
    let suffix = resolve_input_suffix(&data, path.as_deref(), forced.as_deref().or(hint))?;
    if metadata
        && data.len() > metadata_limit()
        && !matches!(
            suffix,
            FileSuffix::Docx | FileSuffix::Xlsx | FileSuffix::Pptx
        )
    {
        return Err(DocumentError::limit("Metadata input exceeds 512 MiB", None));
    }
    let page_range = normalize_page_range_input(page_range)?;
    if suffix != FileSuffix::Pdf && !page_range.is_empty() {
        return Err(DocumentError::request(
            "page_range_invalid",
            "Page ranges are supported only for PDF input",
            Some("page_range"),
        ));
    }
    if !metadata
        && suffix == FileSuffix::Html
        && context.is_none()
        && let Some(path) = path.as_deref()
    {
        let absolute = path.canonicalize()?;
        context = Some(HtmlSourceContext {
            source_uri: local_source_uri(&absolute),
            local_resource_root: absolute.parent().map(Path::to_owned),
            transport_encoding: None,
        });
    }
    Ok(PreparedSource {
        data,
        suffix,
        original_suffix: source_file_suffix(path.as_deref()),
        context,
        document,
        page_range,
    })
}
