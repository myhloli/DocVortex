//! 仅用于将当前产品结果送至原始人工标注的回归断言。输入仅限原始 PDF 和入口名称。
use docvortex_core::text_pipeline::clean_pdf_text;
use docvortex_flash::{PdfModel, validation};
use docvortex_pdf::PdfDocument;
use serde_json::Value;
use std::io::{self, Read};

/// 在已有的阅读顺序和输出快照之间按顺序核对公式，输出坐标再与真实预测逐条校验。
fn detected(doc: &PdfDocument) -> Vec<Vec<(Value, String)>> {
    validation::pipe(doc, false, false, None, &["ordered", "output"])
        .unwrap()
        .into_iter()
        .map(|page| {
            let before = page["ordered"]["sorted_blocks"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| b["type"] == "equation");
            let mut visible = page["output"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| b["type"] == "equation");
            let mut items = Vec::new();
            for block in before {
                let output = visible.next().expect("公式框在归一化阶段丢失");
                assert_eq!(output["content"], "");
                let source = block["content"].as_str().unwrap();
                items.push((output["bbox"].clone(), clean_pdf_text(source, true, false)));
            }
            assert!(visible.next().is_none());
            items
        })
        .collect()
}

/// 在独立进程从标准输入消费实际原件，JSON 输出保留所有块、文字、成员及页面顺序。
fn main() {
    let mut raw = Vec::new();
    io::stdin().lock().read_to_end(&mut raw).unwrap();
    let doc = PdfDocument::open(raw).unwrap();
    let out = io::stdout().lock();
    match std::env::args().nth(1).as_deref() {
        Some("detected") => serde_json::to_writer(out, &detected(&doc)),
        Some("native") => serde_json::to_writer(out, &validation::native_document(&doc).unwrap()),
        Some("model") => serde_json::to_writer(
            out,
            &PdfModel::default()
                .predict(&doc, Default::default())
                .unwrap(),
        ),
        _ => panic!("provide native, model or detected"),
    }
    .unwrap();
}
