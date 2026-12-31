//! 在单独进程逐次重放原项目的环境、缩放与内存预算调用，保留 IEEE 754 的精确结果。
use docvortex_pdf::{DEFAULT_RENDER_MAX_EDGE, RasterOptions, Size, raster::*, session::*};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct Input {
    op: String,
    page_size: Option<Size>,
    dpi: Option<u32>,
    auto_upscale: Option<bool>,
    max_upscale_dpi: Option<u32>,
    max_width_or_height: Option<u32>,
    bitmap_only_max_dpi: Option<String>,
}

/// 只传入待测参数和实际环境，不接收预期值、测试名或 PDF 文件名。
fn main() {
    let input: Input = serde_json::from_reader(std::io::stdin().lock()).unwrap();
    let options = RasterOptions {
        dpi: input.dpi,
        max_width_or_height: input.max_width_or_height.unwrap_or(DEFAULT_RENDER_MAX_EDGE),
        auto_upscale: input.auto_upscale,
        max_upscale_dpi: input.max_upscale_dpi,
    };
    let result = match input.op.as_str() {
        "compute_render_scale" => {
            let cap = input.bitmap_only_max_dpi.map(|s| s.parse::<f64>().unwrap());
            json!(compute_render_scale(input.page_size.unwrap(), options, cap).to_bits())
        }
        "estimate_page_image_bytes" => {
            json!(estimate_page_image_bytes(input.page_size.unwrap(), options))
        }
        "get_pdf_auto_upscale" => json!(get_pdf_auto_upscale()),
        "get_default_pdf_render_dpi" => json!(get_default_pdf_render_dpi()),
        "get_pdf_max_upscale_dpi" => json!(get_pdf_max_upscale_dpi()),
        "get_pdf_render_backend" => match get_pdf_render_backend() {
            Ok(RenderBackend::Session) => json!("session"),
            Ok(RenderBackend::Legacy) => json!("legacy"),
            Err(error) => json!({"code":error.code,"message":error.message}),
        },
        other => panic!("未知的渲染参数调用 {other}"),
    };
    println!("{result}");
}
