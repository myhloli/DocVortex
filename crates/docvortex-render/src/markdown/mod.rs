//! Markdown 文件及可嵌入片段。
pub(crate) mod assets;
pub(crate) mod inline;
pub use assets::build_markdown_image;
pub(crate) mod blocks;
pub(crate) mod table;
pub use assets::{normalize_image_source, resolve_image_source};
pub use blocks::{render_markdown, render_single_block};
pub use inline::{render_inline_content, render_internal_link};
pub use table::format_embedded_html;
