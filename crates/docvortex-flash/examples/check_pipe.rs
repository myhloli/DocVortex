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
fn read(path: &Path, digest: &Value) -> Value {
    let mut bytes = vec![];
    ZlibDecoder::new(fs::read(path).unwrap().as_slice())
        .read_to_end(&mut bytes)
        .unwrap();
    assert_eq!(
        hex::encode(Sha256::digest(&bytes)),
        *digest,
        "{}",
        path.display()
    );
    serde_json::from_slice(&bytes).unwrap()
}
/// 比较每一阶段；只要存在差异便保存 Rust 原始结构和页号。
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let kinds = args[0].split(',').collect::<Vec<_>>();
    let root = Path::new("output/native/pdf/pipe");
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

        let ids: Option<Vec<usize>> = serde_json::from_value(row["ids"].clone()).unwrap();
        let results = validation::pipe(
            &doc,
            row["group"] != "native",
            row["layout"] == true,
            ids.as_deref(),
            &kinds,
        )
        .unwrap_or_else(|e| panic!("{key} {e}"));
        assert_eq!(results.len(), row["pages"].as_array().unwrap().len());
        docs += 1;
        for (n, out) in results.iter().enumerate() {
            pages += 1;
            for &kind in &kinds {
                let (file, field) = kind.split_once('.').unwrap_or((kind, ""));
                if row["pages"][n].get(file).is_none() {
                    continue;
                }
                let v = out.get(kind).unwrap();
                let path = Path::new(key)
                    .join(n.to_string())
                    .join(format!("{kind}.json.zlib"));
                let actual = root.join("rust").join(&path);
                let mut expected = read(
                    &root
                        .join(key)
                        .join(n.to_string())
                        .join(format!("{file}.json.zlib")),
                    &row["pages"][n][file],
                );
                if !field.is_empty() {
                    expected = expected
                        .get_mut(field)
                        .expect("missing reference field")
                        .take();
                }
                if kind == "proposals" {
                    // 基线的浮点打分有整数构造路径。独立导出的双精度数值必须与原值精确相等。
                    for c in expected["candidates"].as_array_mut().unwrap() {
                        assert_eq!(c["candidate"]["score"].as_f64(), c["score"].as_f64());
                        if let Some(n) = c["candidate"]["score"].as_i64() {
                            assert!(n.unsigned_abs() <= 1 << 53)
                        }
                        c["candidate"]["score"] = c["score"].clone();
                    }
                }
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
    if args.len() == 1 {
        assert!(
            kinds.iter().all(|k| stats.contains_key(*k)),
            "missing reference stage"
        );
    }
    assert!(docs > 0 && failures.is_empty());
}
