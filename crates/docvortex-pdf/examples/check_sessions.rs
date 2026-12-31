//! 对照相同输入的进程内和进程外渲染，按像素与编码字节检查分片、顺序和关闭后的所有权。
use docvortex_pdf::{PdfDocument, RasterOptions, images::*, session::*, visuals::*};
use docvortex_schema::RawBlock;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
/// 依照参考文件将浮点比例和实际像素分开核实。
fn summary(v: Vec<RenderedPage>) -> Value {
    Value::Array(
        v.into_iter()
            .map(|item| {
                let (size, data) = match item.data {
                    PageImageData::Pixels(img) => (Some(img.size()), img.into_pixels()),
                    PageImageData::Base64(text) => (None, text.into_bytes()),
                };
                json!([item.scale, size, hex::encode(Sha256::digest(data))])
            })
            .collect(),
    )
}
/// 检查折叠后模型与所有裁片，而非只比对返回图片的个数。
fn summarized(mut pages: Vec<Vec<RawBlock>>) -> Value {
    for b in pages.iter_mut().flatten() {
        if let Some(v) = b.get_mut("image_base64") {
            *v = json!(hex::encode(Sha256::digest(v.as_str().unwrap().as_bytes())))
        }
    }
    json!(pages)
}
/// 同次运行只启用一个环境后端，避免并发修改进程环境。
fn main() {
    let dir = Path::new("output/native/pdf");
    let ix: Value = serde_json::from_slice(&fs::read(dir.join("session.json")).unwrap()).unwrap();
    let backend = std::env::args().nth(1).unwrap();
    let mut calls = 0;
    let mut pages = 0;
    let mut cropped = 0;
    let number = |v: &Value| v.as_u64().unwrap() as usize;
    for p in ix["plans"].as_array().unwrap() {
        let plan = render_process_plan(number(&p[0]), number(&p[1]), number(&p[2]));
        assert_eq!(p[3], json!([plan.len(), plan]));
    }
    let settings = SessionOptions {
        threads: Some(3),
        ..Default::default()
    };
    for group in ix["calls"].as_array().unwrap() {
        if group["backend"] != backend {
            continue;
        }
        let data = fs::read(group["path"].as_str().unwrap()).unwrap();
        for c in group["calls"].as_array().unwrap() {
            let opts = &c["opts"];
            let start = number(&opts["start_page_id"]);
            let end = number(&opts["end_page_id"]);
            let kind = serde_json::from_value(opts["image_type"].clone()).unwrap();
            let raster = RasterOptions {
                dpi: Some(number(&opts["dpi"]) as u32),
                auto_upscale: opts["auto_upscale"].as_bool(),
                ..Default::default()
            };
            let req = RenderRequest {
                start_page_id: start,
                end_page_id: end,
                image_type: kind,
                raster,
                ..Default::default()
            };
            let single = load_images_from_pdf_core(&data, start, Some(end), raster, kind).unwrap();
            assert_eq!(summary(single), c["result"], "inline {}", group["path"]);
            let result = load_images_from_pdf_bytes_range(&data, req, settings, None).unwrap();
            pages += result.len();
            calls += 1;
            assert_eq!(summary(result), c["result"], "batch {}", group["path"]);
        }
    }
    println!(
        "{backend} {calls} calls {pages} pages per mode, {} plans",
        ix["plans"].as_array().unwrap().len()
    );
    for v in ix["visuals"].as_array().unwrap() {
        let data = fs::read(v["path"].as_str().unwrap()).unwrap();
        let doc = PdfDocument::open(data).unwrap();
        let mut model: Vec<Vec<RawBlock>> = serde_json::from_value(v["pages"].clone()).unwrap();
        let mut inline = model.clone();
        attach_visual_block_images_from_pdf(&doc, &mut model, 2, settings, None).unwrap();
        assert_eq!(summarized(model), v["result"], "batch {}", v["path"]);
        for (k, blocks) in inline.iter_mut().enumerate() {
            if blocks.is_empty() {
                continue;
            }
            let pages = load_images_from_pdf_core(
                doc.bytes(),
                k,
                Some(k),
                Default::default(),
                ImageType::Pixels,
            )
            .unwrap();
            attach_visual_block_images(std::slice::from_mut(blocks), &pages, k).unwrap();
            cropped += 1;
        }
        assert_eq!(summarized(inline), v["result"], "inline {}", v["path"]);
    }
    shutdown_pdf_render_executor();
    shutdown_pdf_render_sessions();
    println!(
        "{backend} {cropped} visual pages, {} WebP assets per mode verified",
        cropped * 4
    );
}
