//! 验证布局区域映射、标签和错误消息，生成供独立阅读器回读的 PDF。
#[path = "support/diff.rs"]
mod diff;
use diff::{difference, load};
use docvortex_pdf::visualization::*;
use docvortex_schema::PageInfo;
use serde_json::json;
use std::{fs, path::Path};
/// 用相同输入生成标注，并检查传入的模型未因标注发生变化。
fn main() {
    let base = Path::new("output/native/pdf/overlay");
    let (mut cases, mut regions, mut errors) = (0, 0, 0);
    for r in load(&base.join("index.json")).as_array().unwrap() {
        let key = r["key"].as_str().unwrap();
        let data = fs::read(base.join(format!("{key}-source.pdf"))).unwrap();
        let pages = r["pages"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| {
                serde_json::from_value::<PageInfo>(p.clone())
                    .unwrap_or_else(|e| panic!("{key} {e}"))
            })
            .collect::<Vec<_>>();
        let indices: Option<Vec<usize>> = serde_json::from_value(r["indices"].clone()).unwrap();
        let outcome = render_layout_pdf(&data, &pages, indices.as_deref());
        cases += 1;
        if let Some(text) = r["error"].as_str() {
            assert_eq!(text, outcome.unwrap_err().message);
            errors += 1;
            continue;
        }
        let boxes = collect_layout_regions(&pages).unwrap();
        regions += boxes.len();
        let actual = json!(boxes);
        if r["regions"] != actual {
            panic!("{key} {}", difference(&r["regions"], &actual))
        }
        let pdf = outcome.unwrap_or_else(|e| panic!("{key} {e}"));
        fs::write(base.join(format!("{key}-rust.pdf")), pdf).unwrap()
    }
    println!("{cases} cases {errors} errors {regions} regions");
}
