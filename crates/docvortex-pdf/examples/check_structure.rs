//! 对照整棵逻辑树和每页的标记数据，页面对象归属同时验证原始字符和合并后的字符编号。
#[path = "support/diff.rs"]
mod diff;
use diff::{difference, load};
use docvortex_pdf::{PdfDocument, layout::extract_layout_geometry, structure::*};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};
/// 从独立压缩记录中读取当前文档或一页。
fn record(path: &Path, name: &str) -> Value {
    let f = fs::File::open(path.join(format!("{name}.json.zlib"))).unwrap();
    serde_json::from_reader(flate2::read::ZlibDecoder::new(f)).unwrap()
}
/// 关联文件与基线使用同样的无损十六进制表示。
fn attachments(v: &mut Value) {
    if let Some(nodes) = v.as_array_mut() {
        for node in nodes {
            if let Some(files) = node.get_mut("mathml").and_then(Value::as_array_mut) {
                for f in files {
                    let b: Vec<u8> = serde_json::from_value(f.take()).unwrap();
                    *f = json!({"hex":hex::encode(b)});
                }
                attachments(&mut node["children"]);
            }
        }
    }
}
/// 依次核实名义尺寸、页号映射、结构树和标记内容。
fn main() {
    let base = Path::new("output/native/pdf/structure");
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "all".into());
    let keys: Vec<_> = args.map(|v| v.parse::<usize>().unwrap()).collect();
    let mut failed = vec![];
    let (mut files, mut trees, mut nodes, mut pages, mut objects, mut refs) =
        (0, 0, 0, 0usize, 0usize, 0usize);
    fs::create_dir_all(base.join("rust")).unwrap();
    for (i, row) in load(&base.join("index.json"))
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        if !keys.is_empty() && !keys.contains(&i) {
            continue;
        }
        let mut compare = |field: &str, expected: &Value, actual: Value| {
            if actual != *expected {
                let d = difference(expected, &actual);
                if failed.len() < 18 {
                    eprintln!("diff {i} {field} {d}")
                }
                failed.push(json!([i, field, d]));
                fs::write(
                    base.join("rust").join(format!("{i}-{field}.json")),
                    serde_json::to_vec(&actual).unwrap(),
                )
                .unwrap();
            }
        };
        files += 1;
        let key = row["key"].as_str().unwrap();
        let data = fs::read(row["path"].as_str().unwrap()).unwrap();
        assert_eq!(hex::encode(Sha256::digest(&data)), key);
        let doc = PdfDocument::open(data).unwrap();
        compare(
            "layout",
            &row["layout"],
            json!(extract_layout_geometry(&doc, None)),
        );
        let map = (0..doc.page_count())
            .map(|n| 99 + 2 * n)
            .collect::<Vec<_>>();
        compare(
            "remap",
            &row["remap"],
            json!(extract_layout_geometry(&doc, Some(&map))),
        );
        let tree = read_pdf_structure(&doc);
        if let Some(t) = &tree {
            trees += 1;
            nodes += t.nodes().count();
        }
        let mut result =
            json!({"tree":tree,"membership":tree.as_ref().map(PdfStructure::page_membership)});
        if tree.is_some() {
            attachments(&mut result["tree"]["roots"])
        }
        compare("tree", &record(base, key), result);
        if mode == "all" {
            for (k, _) in row["pages"].as_array().unwrap().iter().enumerate() {
                let expected = record(base, &format!("{key}-{k}"));
                pages += 1;
                objects += expected["objects"].as_array().map_or(0, Vec::len);
                refs += expected["resolved"].as_array().map_or(0, Vec::len);
                let actual = project_page(&doc, k, tree.as_ref());
                compare(&format!("page-{k}"), &expected, actual);
            }
        }
    }
    let report = json!({"files":files,"trees":trees,"nodes":nodes,"pages":pages,"objects":objects,"references":refs,"failures":failed.len()});
    println!("{report}");
    if keys.is_empty() {
        fs::write(
            base.join(format!("report-{mode}.json")),
            serde_json::to_vec(&json!({"counts":report,"failed":failed})).unwrap(),
        )
        .unwrap()
    }
    if !failed.is_empty() {
        std::process::exit(1)
    }
}
/// 将合并后的文字映射回公开逻辑字符编号，保留每个绘制对象其他字段。
fn project_page(doc: &PdfDocument, k: usize, tree: Option<&PdfStructure>) -> Value {
    let page = match docvortex_pdf::read_marked_page(doc, k) {
        Ok(v) => v,
        Err(e) => return json!({"error":e.to_string()}),
    };
    let refs = tree
        .into_iter()
        .flat_map(PdfStructure::nodes)
        .flat_map(StructureNode::references_to_content)
        .filter(|r| r.page_index == Some(k))
        .map(|r| page.resolve(r).iter().map(|o| o.index).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let objects = page
        .objects
        .into_iter()
        .map(|mut o| {
            let chars = std::mem::take(&mut o.chars);
            let mut v = json!(o);
            v["chars"] = json!(chars.into_iter().map(|c| c.char_idx).collect::<Vec<_>>());
            v
        })
        .collect::<Vec<_>>();
    json!({"page_index":page.page_index,"size":page.size,"objects":objects,"annotations":page.annotations,"available":page.available,"resolved":refs})
}
