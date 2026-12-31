//! 从路径或短扩展名查询文档类型、MIME 和调用方可选的解析策略。
//! 这些分组兼容 v0.11.2 的文件发现接口。能登记的附件不一定可直接解析。
pub use crate::detection::{has_mhtml_header, rtf_header_offset};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::LazyLock,
};
type Extensions = BTreeSet<&'static str>;
type Names = BTreeMap<&'static str, &'static str>;

// 仅包含微软二进制及 OOXML 六种签名，供判型时核对原始扩展名。
pub(super) const MS_OFFICE: [&str; 6] = ["doc", "docx", "ppt", "pptx", "xls", "xlsx"];
pub(super) const IWORK: [&str; 3] = ["pages", "numbers", "key"];

pub static PDF_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| BTreeSet::from(["pdf"]));
pub static IMAGE_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| {
    BTreeSet::from([
        "bmp", "gif", "jp2", "jpeg", "jpg", "png", "tif", "tiff", "webp",
    ])
});
pub static ODF_EXTENSIONS: LazyLock<Extensions> =
    LazyLock::new(|| BTreeSet::from(["odp", "ods", "odt"]));
pub static EPUB_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| BTreeSet::from(["epub"]));
pub static OFD_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| BTreeSet::from(["ofd"]));
pub static HTML_EXTENSIONS: LazyLock<Extensions> =
    LazyLock::new(|| BTreeSet::from(["htm", "html", "shtml"]));
pub static MHTML_EXTENSIONS: LazyLock<Extensions> =
    LazyLock::new(|| BTreeSet::from(["mht", "mhtml"]));
pub static CSV_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| BTreeSet::from(["csv", "tsv"]));
pub static TEX_EXTENSIONS: LazyLock<Extensions> =
    LazyLock::new(|| BTreeSet::from(["latex", "tex"]));
pub static TEXT_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| {
    BTreeSet::from([
        "adoc", "asciidoc", "ftxt", "markdown", "md", "mdx", "rst", "text", "txt",
    ])
});
pub static IWORK_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| BTreeSet::from(IWORK));
pub static WPS_FORMATS: LazyLock<BTreeMap<&'static str, [&'static str; 2]>> = LazyLock::new(|| {
    BTreeMap::from([
        ("wps", ["doc", "docx"]),
        ("et", ["xls", "xlsx"]),
        ("dps", ["ppt", "pptx"]),
    ])
});
pub static WPS_EXTENSIONS: LazyLock<Extensions> =
    LazyLock::new(|| WPS_FORMATS.keys().copied().collect());
pub static OFFICE_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| {
    MS_OFFICE
        .into_iter()
        .chain(["rtf"])
        .chain(ODF_EXTENSIONS.iter().copied())
        .chain(WPS_EXTENSIONS.iter().copied())
        .collect()
});

// 文件类型元数据来自 v0.11.2 的两个扩展名字典。相同后缀只保存一条记录。
const TYPES: &[(&str, &str, &str)] = &[
    ("pdf", "pdf", "application/pdf"),
    ("pages", "pages", "application/vnd.apple.pages"),
    ("numbers", "numbers", "application/vnd.apple.numbers"),
    ("key", "key", "application/vnd.apple.keynote"),
    ("doc", "doc", "application/msword"),
    (
        "docx",
        "docx",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ),
    ("ppt", "ppt", "application/vnd.ms-powerpoint"),
    (
        "pptx",
        "pptx",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ),
    ("xls", "xls", "application/vnd.ms-excel"),
    (
        "xlsx",
        "xlsx",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ),
    ("et", "et", "application/wps-office.et"),
    ("wps", "wps", "application/wps-office.wps"),
    ("dps", "dps", "application/wps-office.dps"),
    ("rtf", "rtf", "application/rtf"),
    ("odt", "odt", "application/vnd.oasis.opendocument.text"),
    (
        "ods",
        "ods",
        "application/vnd.oasis.opendocument.spreadsheet",
    ),
    (
        "odp",
        "odp",
        "application/vnd.oasis.opendocument.presentation",
    ),
    ("csv", "csv", "text/csv"),
    ("tsv", "tsv", "text/tab-separated-values"),
    ("epub", "epub", "application/epub+zip"),
    ("ofd", "ofd", "application/ofd"),
    ("html", "html", "text/html"),
    ("htm", "html", "text/html"),
    ("shtml", "html", "text/html"),
    ("mhtml", "mhtml", "multipart/related"),
    ("mht", "mhtml", "multipart/related"),
    ("png", "image", "image/png"),
    ("jpg", "image", "image/jpeg"),
    ("jpeg", "image", "image/jpeg"),
    ("jp2", "image", "image/jp2"),
    ("webp", "image", "image/webp"),
    ("gif", "image", "image/gif"),
    ("bmp", "image", "image/bmp"),
    ("tif", "image", "image/tiff"),
    ("tiff", "image", "image/tiff"),
    ("txt", "text", "text/plain"),
    ("text", "text", "text/plain"),
    ("ftxt", "text", "text/plain"),
    ("md", "markdown", "text/markdown"),
    ("markdown", "markdown", "text/markdown"),
    ("mdx", "markdown", "text/markdown"),
    ("rst", "rst", "text/x-rst"),
    ("tex", "tex", "text/x-tex"),
    ("latex", "tex", "application/x-latex"),
    ("adoc", "asciidoc", "text/plain"),
    ("asciidoc", "asciidoc", "text/plain"),
];

pub static FILE_TYPE_BY_EXTENSION: LazyLock<Names> =
    LazyLock::new(|| TYPES.iter().map(|&(ext, kind, _)| (ext, kind)).collect());
pub static MIME_TYPE_BY_EXTENSION: LazyLock<Names> =
    LazyLock::new(|| TYPES.iter().map(|&(ext, _, mime)| (ext, mime)).collect());
pub static TEXT_FILE_TYPES: LazyLock<Extensions> = LazyLock::new(|| {
    TEXT_EXTENSIONS
        .iter()
        .map(|&ext| FILE_TYPE_BY_EXTENSION[ext])
        .collect()
});

pub use PDF_EXTENSIONS as PAGE_RANGE_PARSE_EXTENSIONS;
pub static TIERED_PARSE_EXTENSIONS: LazyLock<Extensions> =
    LazyLock::new(|| PDF_EXTENSIONS.union(&IMAGE_EXTENSIONS).copied().collect());
pub static FLASH_ONLY_PARSE_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| {
    [
        &OFFICE_EXTENSIONS,
        &HTML_EXTENSIONS,
        &MHTML_EXTENSIONS,
        &CSV_EXTENSIONS,
        &EPUB_EXTENSIONS,
        &OFD_EXTENSIONS,
        &IWORK_EXTENSIONS,
        &TEX_EXTENSIONS,
    ]
    .into_iter()
    .flat_map(|set| set.iter().copied())
    .collect()
});
pub static PARSEABLE_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| {
    TIERED_PARSE_EXTENSIONS
        .union(&FLASH_ONLY_PARSE_EXTENSIONS)
        .copied()
        .collect()
});
pub static INGESTIBLE_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| {
    PARSEABLE_EXTENSIONS
        .union(&TEXT_EXTENSIONS)
        .copied()
        .collect()
});
pub static DISCOVERABLE_EXTENSIONS: LazyLock<Extensions> = LazyLock::new(|| {
    INGESTIBLE_EXTENSIONS
        .difference(&IMAGE_EXTENSIONS)
        .copied()
        .collect()
});

/// pathlib 将末段开头的连续点视为隐藏标记。纯点号主名没有后缀，普通文件末尾的点表示空后缀。
pub(super) fn path_extension(path: &Path) -> Option<&str> {
    let suffix = path.extension()?.to_str()?;
    let stem = path.file_stem()?.as_encoded_bytes();
    stem.iter().any(|&b| b != b'.').then_some(suffix)
}

/// 以点开头的输入整体按扩展名处理，其他路径优先提取末段后缀。保留原版对空白的处理。
pub fn normalize_parse_extension(path_or_ext: impl AsRef<Path>) -> String {
    let path = path_or_ext.as_ref();
    let text = path.to_string_lossy();
    if !text.starts_with('.')
        && let Some(suffix) = path_extension(path)
    {
        return suffix.to_lowercase();
    }
    text.trim_start_matches('.').to_lowercase()
}

/// 对未登记的非空后缀返回其规范化名称，只有空值映射为 unknown。
pub fn file_type_for_extension(path_or_ext: impl AsRef<Path>) -> String {
    let ext = normalize_parse_extension(path_or_ext);
    if ext.is_empty() {
        return "unknown".into();
    }
    FILE_TYPE_BY_EXTENSION
        .get(ext.as_str())
        .map_or(ext, |kind| kind.to_string())
}

/// 未登记的文件类型使用二进制流 MIME。
pub fn mime_type_for_extension(path_or_ext: impl AsRef<Path>) -> &'static str {
    mime_type_for_extension_or(path_or_ext, "application/octet-stream")
}

/// 对应原版允许调用方传入默认 MIME 的变体，未知后缀原样借用默认值。
pub fn mime_type_for_extension_or(path_or_ext: impl AsRef<Path>, default: &str) -> &str {
    MIME_TYPE_BY_EXTENSION
        .get(normalize_parse_extension(path_or_ext).as_str())
        .copied()
        .unwrap_or(default)
}

/// 判断上层调用者能否为该文件选择解析分档。
pub fn is_tiered_parse_extension(path_or_ext: impl AsRef<Path>) -> bool {
    TIERED_PARSE_EXTENSIONS.contains(normalize_parse_extension(path_or_ext).as_str())
}

/// 仅 PDF 允许在输入阶段选择页范围。
pub fn is_page_range_parse_extension(path_or_ext: impl AsRef<Path>) -> bool {
    PAGE_RANGE_PARSE_EXTENSIONS.contains(normalize_parse_extension(path_or_ext).as_str())
}

/// 原生格式固定走 Flash，不能作为可切换档位的图像或 PDF。
pub fn is_flash_only_parse_extension(path_or_ext: impl AsRef<Path>) -> bool {
    FLASH_ONLY_PARSE_EXTENSIONS.contains(normalize_parse_extension(path_or_ext).as_str())
}

/// 仅检查文件名标记和 Office 扩展名，父目录中的标记不影响普通文档。
pub fn is_office_temp_lock_file(path: impl AsRef<Path>) -> bool {
    let path = path.as_ref();
    path.file_name()
        .is_some_and(|s| s.as_encoded_bytes().starts_with(b"~$"))
        && path.extension().is_some_and(|s| {
            OFFICE_EXTENSIONS.contains(s.to_string_lossy().to_lowercase().as_str())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 分类可复用相同元数据，但分档、检索与按页解析需要不同集合。
    #[test]
    fn extension_sets() {
        assert_eq!(TYPES.len(), 46);
        assert_eq!(
            FILE_TYPE_BY_EXTENSION
                .keys()
                .copied()
                .collect::<Extensions>(),
            *INGESTIBLE_EXTENSIONS
        );
        assert!(TIERED_PARSE_EXTENSIONS.is_disjoint(&FLASH_ONLY_PARSE_EXTENSIONS));
        assert_eq!(FLASH_ONLY_PARSE_EXTENSIONS.len(), 27);
        for ext in ["tif", "tiff"] {
            assert_eq!(file_type_for_extension(ext), "image");
            assert_eq!(mime_type_for_extension(ext), "image/tiff");
            assert!(is_tiered_parse_extension(ext));
            assert!(!is_page_range_parse_extension(ext));
            assert!(!DISCOVERABLE_EXTENSIONS.contains(ext));
        }
        assert!(is_page_range_parse_extension("report.PDF"));
        assert!(is_flash_only_parse_extension(".MHT"));
        assert!(DISCOVERABLE_EXTENSIONS.contains("md"));
        assert!(!PARSEABLE_EXTENSIONS.contains("md"));
    }

    /// 无后缀、点号、后备 MIME 和锁文件按原版分别处理。
    #[test]
    fn path_or_short_extension() {
        assert_eq!(normalize_parse_extension("uploads/..PDF"), "uploads/..pdf");
        assert_eq!(normalize_parse_extension("uploads/..a.PDF"), "pdf");
        assert_eq!(normalize_parse_extension(".a.PDF"), "a.pdf");
        assert_eq!(file_type_for_extension("name."), "unknown");
        assert_eq!(
            mime_type_for_extension_or("name.unk", "fallback"),
            "fallback"
        );
        assert!(is_office_temp_lock_file("文件/~$a.WPS"));
        assert!(!is_office_temp_lock_file("~$目录/a.WPS"));
        assert!(!is_office_temp_lock_file("~$a.PDF"));
    }
}
