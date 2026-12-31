//! 在不提供 Python 或参考输入的进程内，从原始 PDF 逐页执行公开能力及所依赖的阶段。
#[path = "../../docvortex-pdf/examples/support/diff.rs"]
mod diff;
use docvortex_flash::validation;
use docvortex_pdf::PdfDocument;
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::Path,
};
/// 解码单个预期值，成功时不持久化冗余副本。
fn read(path: &Path) -> Value {
    let mut bytes = vec![];
    ZlibDecoder::new(fs::read(path).unwrap().as_slice())
        .read_to_end(&mut bytes)
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}
/// 比较每一阶段；只要存在差异便保存 Rust 原始结构和页号。
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let kinds = args[0].split(',').collect::<Vec<_>>();
    let root = Path::new("output/native/pdf/evidence");
    let ix = diff::load(&root.join("index.json"));
    let (mut docs, mut pages) = (0, 0);
    let mut stats = BTreeMap::<String, usize>::new();
    let mut failures = BTreeMap::<String, usize>::new();
    for row in ix.as_array().unwrap() {
        let key = row["key"].as_str().unwrap();
        if args.len() > 1 && !args[1..].iter().any(|s| key.starts_with(s)) {
            continue;
        }
        let data = fs::read(row["path"].as_str().unwrap()).unwrap();
        assert_eq!(hex::encode(Sha256::digest(&data)), row["sha"]);
        let doc = PdfDocument::open(data).unwrap();
        assert_eq!(doc.page_count(), row["pages"].as_array().unwrap().len());
        let model = Path::new("output/oracle/reference")
            .join(key)
            .join("record.json");
        let pages_input = if model.is_file() && kinds.iter().any(|k| k.ends_with("-writes")) {
            diff::load(&model)["model"]["pages"].take()
        } else {
            Value::Null
        };
        docs += 1;
        for n in 0..doc.page_count() {
            pages += 1;
            let s = doc.get_page_snapshot(n, false).unwrap();
            let out = validation::evidence(&doc.page(n).unwrap(), &s, &kinds, pages_input.get(n))
                .unwrap_or_else(|e| panic!("{key} {n} {e}"));
            for &kind in &kinds {
                let v = out.get(kind).unwrap();
                let path = Path::new(key)
                    .join(n.to_string())
                    .join(format!("{kind}.json.zlib"));
                let actual = root.join("rust").join(&path);
                let expected = read(&root.join(&path));
                *stats.entry(kind.into()).or_default() += v.as_array().map_or(1, Vec::len);
                if expected != *v {
                    let count = failures.entry(kind.into()).or_default();
                    *count += 1;
                    if *count < 18 {
                        println!("{key} {n} {kind} {}", diff::difference(&expected, v))
                    }
                    fs::create_dir_all(actual.parent().unwrap()).unwrap();
                    let mut enc =
                        ZlibEncoder::new(fs::File::create(actual).unwrap(), Compression::fast());
                    enc.write_all(&serde_json::to_vec(v).unwrap()).unwrap();
                    enc.finish().unwrap();
                } else if actual.exists() {
                    fs::remove_file(actual).unwrap()
                }
            }
        }
        if docs % 80 == 0 {
            println!("through {key} {pages} {failures:?}")
        }
    }
    println!("{docs} docs {pages} pages {stats:?} failures {failures:?}");
    assert!(docs > 0 && failures.is_empty());
}
