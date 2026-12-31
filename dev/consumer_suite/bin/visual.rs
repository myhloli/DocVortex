use docvortex::{
    PdfDocument,
    image::ImageArray,
    pdf::{
        images::{PageImageData, RenderedPage},
        visuals::{attach_visual_block_images, attach_visual_block_images_from_pdf},
    },
    schema::RawBlock,
    set_runtime_dir,
};
use serde_json::{Value, json};
use std::{env, io, path::Path};

/// 以同一张原始页生成灰度、灰度带透明通道、RGB 和 RGBA 四种内存视图。
fn pages() -> Vec<RenderedPage> {
    let mut out = vec![RenderedPage {
        scale: 1.,
        data: PageImageData::Base64(String::new()),
    }];
    for channels in 1..=4 {
        let pixels = (0..91 * 73 * channels)
            .map(|i| (i * 17 + i / 7) as u8)
            .collect();
        let image = ImageArray::new(91, 73, channels, pixels).unwrap();
        out.push(RenderedPage {
            scale: 1.,
            data: PageImageData::Pixels(image),
        });
    }
    out
}

/// 传入调用者持有的页图或 PDF，记录成功和失败时的完整模型及原始错误。
fn main() {
    set_runtime_dir(std::path::PathBuf::from(env::args_os().nth(1).unwrap())).unwrap();
    let mode = env::args().nth(2).unwrap();
    let input = Path::new("sample.pdf");
    let document =
        (mode == "session" || mode == "legacy").then(|| PdfDocument::from_path(input).unwrap());
    let jobs: Vec<Value> = serde_json::from_reader(io::stdin().lock()).unwrap();
    let pixels = pages();
    let mut output = Vec::new();
    for job in jobs {
        let mut model: Vec<Vec<RawBlock>> = serde_json::from_value(job["pages"].clone()).unwrap();
        let result = if mode == "pixels" {
            let images = job["images"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| pixels[v.as_u64().unwrap() as usize].clone())
                .collect::<Vec<_>>();
            attach_visual_block_images(&mut model, &images, 3)
        } else {
            let fresh = (mode == "fresh").then(|| PdfDocument::from_path(input).unwrap());
            let doc = fresh.as_ref().or(document.as_ref()).unwrap();
            let window = job["window"].as_u64().unwrap() as usize;
            let res = attach_visual_block_images_from_pdf(
                doc,
                &mut model,
                window,
                Default::default(),
                None,
            );
            assert_eq!(doc.page_count(), 2);
            res
        };
        output.push(json!({"blocks":model,"error":result.err().map(|e|e.message)}));
    }
    serde_json::to_writer(io::stdout().lock(), &output).unwrap();
}
