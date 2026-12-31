//! 只从 SDK 公共入口重新打开文档。测试侧提供宿主应答，不给预测器传入任何预期候选或评分。
#[path = "../../docvortex-pdf/examples/support/diff.rs"]
mod diff;
use docvortex::{
    PdfDocument,
    analyzers::{
        native::{PdfModel, PdfPredictOptions, UnicodeErrorLineCandidate},
        pdf::assess_layout_page,
    },
    schema::{DocumentError, ErrorKind, Result},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

/// 对同一文档执行一轮预测，捕获每批真实输入；错误时仍保留调用后可观测的模型状态。
fn predict(model: &mut PdfModel, doc: &PdfDocument, q: &Value) -> Value {
    let replies = q["replies"].as_array().unwrap();
    let mut batches = Vec::new();
    let mut repair = |batch: &[UnicodeErrorLineCandidate]| -> Result<BTreeMap<usize, String>> {
        let reply = &replies[batches.len()];
        batches.push(json!(batch));
        Ok(serde_json::from_value(reply.clone())?)
    };
    let options = PdfPredictOptions {
        pdf_structure: q["mode"].as_str().unwrap(),
        collect_layout_diagnostics: q["layout"].as_bool().unwrap(),
        unicode_error_line_repairer: if q["op"] == "none" {
            None
        } else {
            Some(&mut repair)
        },
    };
    let mut result = match model.predict(doc, options) {
        Ok(pages) => {
            let independent = pages
                .iter()
                .map(|p| assess_layout_page(p))
                .collect::<Vec<_>>();
            json!({"pages":pages,"standalone":independent})
        }
        Err(e) => {
            assert_eq!(e.kind, ErrorKind::InvalidRequest);
            json!({"error":e})
        }
    };
    assert_eq!(replies.len(), batches.len());
    result["batches"] = json!(batches);
    result["confidence"] = json!(model.layout_page_confidences);
    result["assessments"] = json!(model.layout_page_assessments);
    result["diagnostics"] = json!(model.diagnostics);
    result["extensions"] = json!(model.extensions);
    result
}

/// 验证宿主主动结束处理时错误原样传播，后续调用不复用已经丢弃的候选或诊断。
fn reject_repair(doc: &PdfDocument, m: &mut PdfModel) {
    let mut calls = 0;
    let expected = DocumentError::request("host_failed", "repair provider failed", None);
    let result = m.predict(
        doc,
        PdfPredictOptions {
            collect_layout_diagnostics: true,
            unicode_error_line_repairer: Some(&mut |_| {
                calls += 1;
                Err(expected.clone())
            }),
            ..Default::default()
        },
    );
    assert_eq!(result.unwrap_err(), expected);
    assert_eq!(calls, 1);
    assert!(
        m.layout_page_assessments.is_empty() && m.extensions.is_empty() && m.diagnostics.is_empty()
    );
}

/// 使用一个模型顺序加载多份文件，独立比较错误分支和调用之后留下的状态。
fn main() {
    let root = Path::new("output/native/pdf/predict");
    let cases = diff::load(&root.join("index.json"));
    let mut model = PdfModel::default();
    let (mut n, mut pages, mut batches, mut lines) = (0, 0, 0, 0);
    for (i, row) in cases.as_array().unwrap().iter().enumerate() {
        let data = fs::read(row["path"].as_str().unwrap()).unwrap();
        assert_eq!(hex::encode(Sha256::digest(&data)), row["sha"]);
        let doc = PdfDocument::open(data).unwrap();
        if i == 0 {
            reject_repair(&doc, &mut model);
        }
        for q in row["cases"].as_array().unwrap() {
            let got = predict(&mut model, &doc, q);
            if got != q["expected"] {
                fs::write(
                    root.join(format!("rust-{n}.json")),
                    serde_json::to_vec(&got).unwrap(),
                )
                .unwrap();
                panic!(
                    "case {n} {} {} {}",
                    row["path"],
                    q["op"],
                    diff::difference(&q["expected"], &got)
                );
            }
            n += 1;
            pages += got["standalone"].as_array().map_or(0, Vec::len);
            for b in got["batches"].as_array().unwrap() {
                batches += 1;
                lines += b.as_array().unwrap().len();
            }
        }
    }
    assert!(n >= 13 && lines >= 77);
    println!(
        "{n} calls {pages} page assessments {batches} batches {lines} candidates, 1 host failure, all matched"
    );
}
