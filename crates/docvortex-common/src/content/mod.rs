pub mod inline;
pub mod mathml;
pub mod spans;
pub mod table;
pub mod tex;
pub mod text;

mod normalization;
pub use normalization::normalize_pdf_model_text;
