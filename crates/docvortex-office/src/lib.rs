//! Office 家族的原生读取器。共享受限的存档、关系及图像访问，输出标准原始页。
#![forbid(unsafe_code)]
pub use docvortex_formats::RawPages;
use docvortex_formats::package::{Package, failed};
use docvortex_schema::{
    DocumentError, DocumentProperties, FileSuffix, PageCountKind, Result, invalid,
};
mod metadata;
pub mod opc;
pub use metadata::{read_ooxml_file_properties, read_ooxml_properties};
pub mod binary;
pub mod ole;
pub use metadata::read_ole_properties;
#[cfg(feature = "validation")]
#[doc(hidden)]
pub use metadata::read_ole_property_streams;
pub mod charts;
pub mod equation;
pub mod images;
pub mod rich;
pub mod spreadsheet;
pub mod word_notes;
pub mod xlsx;

/// 原生格式转换器通过结构化值组装嵌套内容，只在最终页边界提取对象。
fn raw_pages(pages: Vec<Vec<serde_json::Value>>) -> Result<RawPages> {
    pages
        .into_iter()
        .map(|page| {
            page.into_iter()
                .map(|v| match v {
                    serde_json::Value::Object(map) => Ok(map),
                    _ => Err(invalid("Invalid native block")),
                })
                .collect()
        })
        .collect()
}
pub mod docx;
pub use docx::DocxModel;

pub mod pptx;
mod slides;
#[cfg(test)]
mod tests;
pub use pptx::PptxModel;

pub use xlsx::XlsxModel;

mod officeart;
pub mod xls;

pub use xls::XlsModel;
pub mod ppt;
pub use ppt::PptModel;
pub mod doc;
pub use doc::DocModel;
pub use rtf::read_rtf_properties;
pub mod rtf;
pub use rtf::RtfModel;
pub mod odf;
pub use odf::OdpModel;
pub use odf::OdsModel;
pub use odf::OdtModel;
pub use odf::read_odf_properties;

pub mod iwork;

#[cfg(all(test, feature = "validation"))]
mod contracts;
