//! HTML 正文、来源映射与嵌入片段。
pub(crate) mod urls;
pub use urls::{sanitize_image_source, sanitize_link_url};
pub(crate) mod sanitizer;
pub use sanitizer::{is_supported_html_markup, sanitize_html_fragment};
mod autolink;
mod inline;
mod lists;
mod renderer;
mod table;
mod visual;
pub use renderer::render_html;
mod embed;
pub use embed::embed_html_images;
