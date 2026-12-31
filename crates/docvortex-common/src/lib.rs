//! 各文档格式共用的文件识别、内容及素材服务。
pub mod language;
pub use docvortex_core::runtime::{runtime_dir, set_runtime_dir};
pub mod assets;
pub mod encoding;
pub mod files;
mod gb_overrides;
pub mod page_range;

pub mod content;
pub mod geometry;
pub mod unicode;

pub mod image_encoding;
pub mod layout;
pub mod markup;
pub mod postprocess;
pub mod properties;
pub mod symbols;
pub mod xycut;
