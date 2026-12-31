use docvortex::filetypes::*;
use serde_json::{Value, json};

/// 批量返回 SDK 公开的分类集合、文件名查询和有界文件头探测结果，供原版逐项对照。
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (names, headers): (Vec<String>, Vec<Vec<u8>>) =
        serde_json::from_reader(std::io::stdin().lock())?;
    let items = names
        .iter()
        .map(|name| {
            json!([
                normalize_parse_extension(name),
                file_type_for_extension(name),
                mime_type_for_extension(name),
                mime_type_for_extension_or(name, "备用"),
                is_tiered_parse_extension(name),
                is_page_range_parse_extension(name),
                is_flash_only_parse_extension(name),
                is_office_temp_lock_file(name),
                docvortex::detection::source_file_suffix(Some(std::path::Path::new(name)))
            ])
        })
        .collect::<Vec<Value>>();
    let signatures = headers
        .iter()
        .map(|bytes| (rtf_header_offset(bytes), has_mhtml_header(bytes)))
        .collect::<Vec<_>>();
    let sets = json!({
        "PDF_EXTENSIONS":&*PDF_EXTENSIONS,
        "IMAGE_EXTENSIONS":&*IMAGE_EXTENSIONS,
        "ODF_EXTENSIONS":&*ODF_EXTENSIONS,
        "EPUB_EXTENSIONS":&*EPUB_EXTENSIONS,
        "OFD_EXTENSIONS":&*OFD_EXTENSIONS,
        "WPS_FORMATS":&*WPS_FORMATS,
        "WPS_EXTENSIONS":&*WPS_EXTENSIONS,
        "OFFICE_EXTENSIONS":&*OFFICE_EXTENSIONS,
        "HTML_EXTENSIONS":&*HTML_EXTENSIONS,
        "MHTML_EXTENSIONS":&*MHTML_EXTENSIONS,
        "CSV_EXTENSIONS":&*CSV_EXTENSIONS,
        "IWORK_EXTENSIONS":&*IWORK_EXTENSIONS,
        "TEX_EXTENSIONS":&*TEX_EXTENSIONS,
        "TEXT_EXTENSIONS":&*TEXT_EXTENSIONS,
        "TIERED_PARSE_EXTENSIONS":&*TIERED_PARSE_EXTENSIONS,
        "PAGE_RANGE_PARSE_EXTENSIONS":&*PAGE_RANGE_PARSE_EXTENSIONS,
        "FLASH_ONLY_PARSE_EXTENSIONS":&*FLASH_ONLY_PARSE_EXTENSIONS,
        "PARSEABLE_EXTENSIONS":&*PARSEABLE_EXTENSIONS,
        "INGESTIBLE_EXTENSIONS":&*INGESTIBLE_EXTENSIONS,
        "DISCOVERABLE_EXTENSIONS":&*DISCOVERABLE_EXTENSIONS,
        "FILE_TYPE_BY_EXTENSION":&*FILE_TYPE_BY_EXTENSION,
        "TEXT_FILE_TYPES":&*TEXT_FILE_TYPES,
        "MIME_TYPE_BY_EXTENSION":&*MIME_TYPE_BY_EXTENSION,
    });
    serde_json::to_writer(std::io::stdout().lock(), &(sets, items, signatures))?;
    Ok(())
}
