//! DocVortex 独立 Rust SDK。文档、模型和素材持有数据，导出不依赖源文件。
#![forbid(unsafe_code)]
pub use assets::AssetStore;
pub use docvortex_image as image;
/// 文档素材、图片转码及像素操作共用一个公共入口。
pub mod assets {
    pub use docvortex_common::assets::*;
    pub use docvortex_image::{
        ImageArray, ImageArtifact, ImageFormat, calculate_contrast, crop_pil_image,
        encode_crop_as_jpeg_data_uri, encode_crop_as_webp_data_uri, image_size,
        rotate_image_to_upright, transcode_image,
    };
    pub use docvortex_schema::validate_image_sidecar_path;
}
pub use docvortex_common::{files, language, runtime_dir, set_runtime_dir};
pub use docvortex_ofd as ofd;
pub use docvortex_office as office;
pub use docvortex_schema as schema;
pub use files::ExportResult;
pub use schema::{
    Diagnostic, DocumentError, ErrorKind, JsonOptions, MiddleJson, ModelJson, Result,
};
use std::path::Path;
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod bundle;
pub use bundle::{load_bundle, save_bundle};

#[derive(Debug, Clone)]
pub struct DocumentResult {
    pub middle_json: MiddleJson,
    pub assets: AssetStore,
    pub model_json: Option<ModelJson>,
    pub diagnostics: Vec<Diagnostic>,
}
impl DocumentResult {
    /// 从已有语义文档建立可复用结果，无需重新分析源文件。
    pub fn new(middle_json: MiddleJson) -> Self {
        Self {
            middle_json,
            assets: AssetStore::new(),
            model_json: None,
            diagnostics: Vec::new(),
        }
    }
    /// 只返回精简语义协议，素材与诊断保留在结果中。
    pub fn to_dict(&self) -> serde_json::Value {
        self.middle_json.to_dict(JsonOptions::default())
    }
    /// 保存包含所有内部素材和可选分析模型的离线包。
    pub fn save_bundle(&self, path: impl AsRef<Path>, overwrite: bool) -> Result<ExportResult> {
        save_bundle(self, path, overwrite)
    }
}
pub use docvortex_common::{content, geometry, markup, page_range, postprocess};
pub use docvortex_formats::{self as formats, HtmlSourceContext, detection, filetypes};
pub use docvortex_pdf as pdf;
pub use pdf::{PdfDocument, PdfPage};
pub use schema::{DocumentMetadata, DocumentProperties, FileSuffix, PageCountKind, PageInfo};
pub mod source;
pub use source::Source;
mod analysis;
/// 验收工具在同一分派路径注入基线测试提供的属性读取依赖。
#[cfg(feature = "validation")]
#[doc(hidden)]
pub mod validation {
    pub use crate::analysis::{analyze_using, metadata_using};
}
pub use analysis::{
    AnalysisResult, MetadataOptions, MetadataResult, ParseOptions, PostprocessOptions, analyze,
    extract_metadata, parse, postprocess_document,
};
mod pdf_analysis;
mod pdf_metadata;
pub use docvortex_render as render;
pub use render::{RenderFormat, RenderMode, RenderOptions};
mod export;
pub use docvortex_pagination as image_pagination;
pub use export::{ConvertOptions, PreparedExport, RenderArtifact, convert, render_artifact};
pub use pdf::pagination as pdf_pagination;
pub use pdf::{layout, visualization};
pub use render::html::embed_html_images;
/// 提供给外部布局、表格和文字融合调用方的独立证据接口。
pub mod analyzers {
    pub use docvortex_flash as pdf;
    /// 各格式原生模型的统一导入入口，保留独立模型的专用选项和返回类型。
    pub mod native {
        pub use docvortex_flash::{
            PdfModel, PdfPredictOptions, UnicodeErrorLineCandidate, UnicodeErrorLineRepairer,
        };
        pub use docvortex_formats::{csv::CsvModel, epub::EpubModel, html::HtmlModel};
        pub use docvortex_ofd::OfdModel;
        pub use docvortex_office::{
            DocModel, DocxModel, OdpModel, OdsModel, OdtModel, PptModel, PptxModel, RtfModel,
            XlsModel, XlsxModel,
        };
    }
}
