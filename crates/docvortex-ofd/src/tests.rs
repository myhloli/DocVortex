use super::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path};

/// 从还未应用分栏和表格规则的页面提取原始几何证据。
fn snapshot(s: scene::Scene) -> Value {
    let lines = s
        .lines
        .iter()
        .map(|l| {
            json!([
                l.text,
                l.bbox,
                l.angle,
                l.size,
                l.order,
                l.layer,
                l.template,
                l.runs[0].1,
                l.source,
                l.interval,
                l.dy,
                l.first,
                l.last,
                l.origins
            ])
        })
        .collect::<Vec<_>>();
    let axes = s
        .axes
        .iter()
        .map(|l| json!([l.bbox, l.horizontal, l.width, l.order]))
        .collect::<Vec<_>>();
    let images = s
        .images
        .iter()
        .map(|p| json!([p.bbox, p.order, p.payload]))
        .collect::<Vec<_>>();
    json!([
        s.physical,
        s.content,
        lines,
        axes,
        images,
        s.diagnostics
            .iter()
            .map(|d| (&d.code, &d.message))
            .collect::<Vec<_>>()
    ])
}
#[test]
#[ignore = "需要本机 OFD 语料和固定版测试附件"]
/// 在独立进程中比较逐页字形、轴线、属性和诊断，不修改参照数据。
fn raw_scenes() {
    let root = Path::new("../../output/native/ofd-scenes");
    let inputs: Vec<String> =
        serde_json::from_slice(&fs::read(root.join("index.json")).unwrap()).unwrap();
    fs::create_dir_all(root.join("rust")).unwrap();
    for key in inputs {
        let data = fs::read(root.join("../inputs").join(&key)).unwrap();
        assert_eq!(hex::encode(Sha256::digest(&data)), key);
        let result = match package::Archive::open(&data).and_then(|a| scene::expand(&a)) {
            Ok(s) => json!(s.into_iter().map(snapshot).collect::<Vec<_>>()),
            Err(e) => json!([format!("{:?}", e.format.unwrap()), e.message]),
        };
        fs::write(
            root.join("rust").join(key),
            serde_json::to_vec(&result).unwrap(),
        )
        .unwrap();
    }
}

use docvortex_core::ofd_tables::{self as grid, AxisLine, Budget};
use geometry::BBox;
use serde::de::DeserializeOwned;

/// 仅接受已固定的测试参数格式，反序列化失败视为输入契约变化。
fn decode<T: DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap()
}
/// 还原基线对截断、越界、无穷和非数字输入的数值快照。
fn vector<const N: usize>(v: &Value) -> [f64; N] {
    let xs = v.as_array().unwrap();
    assert_eq!(xs.len(), N);
    std::array::from_fn(|i| {
        xs[i]
            .as_f64()
            .unwrap_or_else(|| xs[i].as_str().unwrap().parse().unwrap())
    })
}
/// 从原始轴线快照恢复有向投影，保留传入次序。
fn axes(v: &Value) -> Vec<AxisLine> {
    decode::<Vec<(bool, f64, f64, f64)>>(v)
        .into_iter()
        .map(|(horizontal, coordinate, start, end)| AxisLine {
            horizontal,
            coordinate,
            start,
            end,
        })
        .collect()
}
/// 用同一输入单独重算几何、组行、排序与投影，避免端到端判等掩盖中间结果差异。
fn component(op: &str, v: &Value) -> Value {
    match op {
        "ofd_glyph_geometries" => {
            let origins = v[2]
                .as_array()
                .unwrap()
                .iter()
                .map(vector)
                .collect::<Vec<_>>();
            let boxes = v[3]
                .as_array()
                .unwrap()
                .iter()
                .map(vector)
                .collect::<Vec<_>>();
            json!(
                docvortex_core::ofd_text_geometry::glyph_geometries(
                    vector(&v[0]),
                    vector(&v[1]),
                    &origins,
                    &boxes,
                    vector(&v[4])
                )
                .unwrap()
                .into_iter()
                .map(|item| item.map(|g| (g.bbox, g.quad, g.origin)))
                .collect::<Vec<_>>()
            )
        }
        "ofd_table_components" => {
            let r = grid::components(
                &axes(&v[0]),
                Budget::new(decode(&v[1]), decode(&v[2])).unwrap(),
            )
            .unwrap();
            json!([r.value.unwrap_or_default(), r.budget_count, r.exceeded])
        }
        "ofd_table_closed_frame" | "ofd_table_logical_cells" => {
            let (x, y, axes) = (
                decode::<Vec<f64>>(&v[0]),
                decode::<Vec<f64>>(&v[1]),
                axes(&v[2]),
            );
            if op == "ofd_table_closed_frame" {
                return json!(grid::closed_frame(&x, &y, &axes).unwrap());
            }
            let r = grid::logical_cells(
                &x,
                &y,
                &axes,
                Budget::new(decode(&v[3]), decode(&v[4])).unwrap(),
            )
            .unwrap();
            json!([r.value, r.budget_count, r.exceeded])
        }
        "project_page" => {
            let mut scene = scene::Scene::default();
            scene.physical = decode(&v["physical"]);
            scene.content = decode(&v["content"]);
            scene.index = decode(&v["index"]);
            scene.lines = decode(&v["lines"]);
            scene.axes = decode::<Vec<(BBox, bool, f64, usize)>>(&v["axes"])
                .into_iter()
                .map(|(bbox, horizontal, width, order)| path::Axis {
                    bbox,
                    horizontal,
                    width,
                    order,
                })
                .collect();
            scene.images = decode::<Vec<(BBox, usize, Option<String>)>>(&v["images"])
                .into_iter()
                .map(|(bbox, order, payload)| images::Picture {
                    bbox,
                    order,
                    payload,
                })
                .collect();
            json!(reading::project(vec![scene]).unwrap()[0])
        }
        _ => {
            let (lines, excluded, barriers): (Vec<text::Line>, Vec<bool>, Vec<BBox>) = decode(v);
            match op {
                "merge_same_baseline_lines" => json!(assembly::same_baseline(&lines)),
                "merge_source_adjacent_lines" => {
                    json!(assembly::source_adjacent(lines, excluded, &barriers).0)
                }
                "source_inline_order_groups" => {
                    json!(assembly::groups(&lines, &excluded, &barriers).inline)
                }
                "source_parallel_row_groups" => {
                    json!(assembly::groups(&lines, &excluded, &barriers).parallel)
                }
                _ => panic!("unexpected {op}"),
            }
        }
    }
}
/// JSON 整数和浮点数按数学值等价，其他字段保持严格比较。
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(l, r)| same(l, r))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len() && x.iter().all(|(k, l)| y.get(k).is_some_and(|r| same(l, r)))
        }
        _ => a == b,
    }
}
#[test]
#[ignore = "需要原始 OFD 组行、表格及字形测试捕获"]
/// 逐条回放全部有效调用，保留变化的完整结果供复查。
fn component_replay() {
    let root = Path::new("../../output/native/ofd-components");
    let s = fs::read_to_string(root.join("calls.jsonl")).unwrap();
    let mut diff = vec![];
    let mut counts = std::collections::BTreeMap::new();
    for (i, line) in s.lines().enumerate() {
        let (op, args, expected): (String, Value, Value) = serde_json::from_str(line).unwrap();
        let actual = component(&op, &args);
        if !same(&actual, &expected) {
            diff.push(json!([i, op, actual]));
        }
        *counts.entry(op).or_insert(0) += 1;
    }
    fs::write(
        root.join("report.json"),
        serde_json::to_vec(&json!({"totals":counts,"differences":diff})).unwrap(),
    )
    .unwrap();
    assert_eq!(counts.len(), 9);
    assert_eq!(diff.len(), 0);
}
#[test]
/// 模型复用时失败的输入不能向调用者返回上次预测遗留的降级诊断。
fn reset_on_error() {
    let mut model = OfdModel::default();
    model
        .diagnostics
        .push(docvortex_schema::Diagnostic::new("prev", "msg", Some(0)));
    assert!(model.predict(b"not a package").is_err());
    assert!(model.diagnostics.is_empty());
}

/// 从最小完整行构造角度和基线用例，各次调用独立持有文字与坐标。
pub(super) fn test_line(angle: i32) -> text::Line {
    text::Line {
        text: String::new(),
        bbox: [0., 0., 10., 5.],
        origins: vec![],
        first: [0.; 4],
        last: [0.; 4],
        angle,
        size: 3.,
        order: 0,
        layer: "Body".into(),
        template: None,
        runs: vec![],
        source: None,
        interval: None,
        dy: false,
    }
}

#[test]
#[ignore = "需要 dev/ofd_numbers.py 采集的原版全角度和动态字体用例"]
/// 投影和字体边界连同负零逐位对照。重放所有合段样本并将差异精确定位到上游用例。
fn numbers_replay() {
    check_numbers("ofd-numbers", 4984);
}

#[test]
#[ignore = "需要 dev/ofd_boundary.py 采集的原版特殊数值"]
/// 极大整数、非有限值和非规范角度按实际可由 Rust 类型完整携带的参数逐位回放。
fn boundary_replay() {
    check_numbers("ofd-boundary", 45);
}

/// 按来源批次读取独立清单，各组输出各自的逐用例报告，缺项同样终止验证。
fn check_numbers(group: &str, expected: usize) {
    let root = Path::new("../../output/native").join(group);
    let rows: Vec<Value> =
        serde_json::from_slice(&fs::read(root.join("index.json")).unwrap()).unwrap();
    let mut actual = vec![Value::Null; rows.len()];
    for (i, row) in rows.iter().enumerate() {
        let v = &row["inputs"];
        actual[i] = match row["op"].as_str().unwrap() {
            "line_baseline" => {
                let (origins, angle): (Vec<[u64; 2]>, i32) = decode(v);
                let mut line = test_line(angle);
                line.origins = origins
                    .into_iter()
                    .map(|xy| xy.map(f64::from_bits))
                    .collect();
                json!(line.baseline().to_bits())
            }
            "upright_box" => {
                let (bbox, angle): ([u64; 4], i32) = decode(v);
                json!(assembly::upright(bbox.map(f64::from_bits), angle).map(f64::to_bits))
            }
            "merge_paragraph_blocks" => reading::test_paragraphs(v),
            "glyph_bbox" => continue,
            _ => unreachable!(),
        };
    }
    for fmt in ["glyf", "cff"] {
        let ids: Vec<_> = rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                (row["op"] == "glyph_bbox" && row["inputs"][0] == fmt).then_some(i)
            })
            .collect();
        if ids.is_empty() {
            continue;
        }
        let font = fs::read(root.join(fmt)).unwrap();
        let boxes =
            fonts::measure_test_font(&font, &ids.iter().map(|&i| &rows[i]).collect::<Vec<_>>());
        assert_eq!(ids.len(), boxes.len());
        for (i, r) in ids.into_iter().zip(boxes) {
            actual[i] = r;
        }
    }
    assert_eq!(rows.len(), expected);
    let mut counts = std::collections::BTreeMap::new();
    let mut diffs = Vec::new();
    for (i, (row, v)) in rows.iter().zip(actual).enumerate() {
        *counts.entry(row["op"].as_str().unwrap()).or_insert(0usize) += 1;
        if row["expected"] != v {
            diffs.push(json!({"case":row["suite"],"index":i,"got":v}));
        }
    }
    fs::write(
        root.join("report.json"),
        serde_json::to_vec(&json!({"counts":counts,"differences":diffs})).unwrap(),
    )
    .unwrap();
    assert_eq!(diffs.len(), 0);
}
