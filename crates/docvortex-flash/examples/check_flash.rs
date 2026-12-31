//! 在不提供 Python 或参考输入的进程内，从原始 PDF 逐页执行公开能力及所依赖的阶段。
#[path = "../../docvortex-pdf/examples/support/diff.rs"]
mod diff;
use docvortex_flash::validation;
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use serde_json::Value;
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
/// 原始单元边界可以直接继承轻量测试的整数表框，仅对坐标执行 SDK 类型转换。
fn cell_boxes(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(cell_boxes),
        Value::Object(m) => {
            for key in ["cells", "nested"] {
                if let Some(Value::Array(cells)) = m.get_mut(key) {
                    for cell in cells {
                        let b: docvortex_pdf::Box4 =
                            serde_json::from_value(cell["bbox"].clone()).unwrap();
                        cell["bbox"] = serde_json::json!(b)
                    }
                }
            }
            if let Some(a) = m.get_mut("x_tracks") {
                let x: Vec<f64> = serde_json::from_value(a.take()).unwrap();
                *a = serde_json::json!(x)
            }
            m.values_mut().for_each(cell_boxes)
        }
        _ => {}
    }
}
/// 合成文字行支持整数字面量，显式映射到 SDK 的浮点几何和字体指标，不改变任何索引或枚举类型。
fn physical(v: &mut Value, in_field: bool) {
    match v {
        Value::Object(m) => {
            for (k, v) in m {
                physical(
                    v,
                    matches!(
                        k.as_str(),
                        "bbox"
                            | "_native_annotation_parent_bbox"
                            | "ink_bbox"
                            | "source_bbox"
                            | "_tight_output_bbox"
                            | "_local_output_line_bboxes"
                            | "_line_heights"
                            | "_local_line_bboxes"
                            | "_lane_interval"
                            | "_inline_math_regions"
                            | "_geometry_barriers"
                            | "effective_height"
                            | "baseline"
                            | "em_height"
                            | "geometry_confidence"
                            | "font_coverage"
                            | "dominant_font_weight"
                            | "body_height"
                            | "body_weight"
                            | "median_glyph_width"
                            | "leading_emphasis_width"
                            | "leading_typography_width"
                            | "native_title_label_left"
                            | "native_typographic_scale"
                            | "inline_math_regions"
                            | "regions"
                    ),
                )
            }
        }
        Value::Array(a) => {
            for item in a {
                physical(item, in_field)
            }
        }
        Value::Number(n) if in_field && n.is_i64() => {
            let k = n.as_i64().unwrap();
            assert!(k.unsigned_abs() <= 1 << 53);
            *v = serde_json::json!(k as f64)
        }
        _ => {}
    }
}
/// 对比专项调用的每一个字段并分别汇总，失败输入保留 Rust 原始输出。
fn main() {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let stages = args
        .iter()
        .find_map(|s| s.strip_prefix("stages="))
        .map(|s| s.split(',').collect::<Vec<_>>());
    let filter = args
        .iter()
        .skip(1)
        .filter(|s| !s.starts_with("stages="))
        .collect::<Vec<_>>();
    let root = Path::new("output/native/pdf/calls");
    fs::create_dir_all(root.join("rust")).unwrap();
    let ix = diff::load(&root.join(format!("{}.json", args[0])));
    let mut stats = BTreeMap::new();
    let mut failures = BTreeMap::new();
    for (i, row) in ix.as_array().unwrap().iter().enumerate() {
        let key = row["key"].as_str().unwrap();
        let op = row["op"].as_str().unwrap();
        let op = if op == "evaluate" && args.iter().any(|s| s == "prepare") {
            "prepare"
        } else {
            op
        };
        if !filter.is_empty() && !filter.iter().any(|&x| x == op || x == &i.to_string()) {
            continue;
        }
        let path = format!("{key}.zlib");
        let mut record = read(&root.join(&path));
        // 仅直接调用的合成块含整数物理坐标，输入与目标按同一模型坐标类型解析。
        if matches!(args[0].as_str(), "paragraphs" | "association") || op == "domain_suffix" {
            physical(&mut record["request"]["blocks"], false);
        }
        let actual = root.join("rust").join(&path);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            validation::direct(op, record["request"].take())
        }));
        let failed = result.is_err();
        let mut v = match result {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => serde_json::json!({"error":e.to_string()}),
            Err(_) => {
                eprintln!("panic in {i} {key}");
                Value::Null
            }
        };
        // 合成行允许整数坐标；仅将无损表示的物理框转换为 SDK 声明的 f64。
        if matches!(
            args[0].as_str(),
            "early_math"
                | "closing"
                | "display_math"
                | "spatial_math"
                | "assemble"
                | "paragraphs"
                | "association"
        ) || matches!(
            op,
            "lane_profile"
                | "reference_regions"
                | "wrapped_titles"
                | "compact_prepared_lines"
                | "metric_titles"
                | "domain_suffix"
        ) {
            if op == "bind" {
                physical(&mut record["result"]["blocks"], false)
            } else {
                physical(&mut record["result"], false)
            }
        }
        if op == "separators" {
            // 模拟页允许使用整数字面量传入原始分隔线，公开坐标统一为双精度。
            let boxes: Vec<Vec<docvortex_pdf::Box4>> =
                serde_json::from_value(record["result"].take()).unwrap();
            record["result"] = serde_json::json!(boxes);
        }
        if op == "space_lines" {
            for row in record["result"].as_array_mut().unwrap() {
                let b: docvortex_pdf::Box4 = serde_json::from_value(row["bbox"].clone()).unwrap();
                row["bbox"] = serde_json::json!(b);
            }
        }
        if op == "prepare" {
            record["result"]
                .as_object_mut()
                .unwrap()
                .retain(|k, _| matches!(k.as_str(), "text" | "primitive_count"));
        }
        if matches!(
            op,
            "grid"
                | "repeated"
                | "seams"
                | "single"
                | "vector"
                | "text_grid"
                | "hybrid"
                | "multi"
                | "rule_band"
                | "interleaved"
                | "banded_numeric"
                | "nested"
                | "aligned"
                | "rowspan"
                | "column_group"
                | "row_group"
                | "body"
                | "centered"
                | "diagnose"
                | "evaluate"
                | "recover"
                | "render_table"
        ) {
            cell_boxes(&mut record["result"])
        }
        if let Some(names) = &stages {
            for item in [&mut record["result"], &mut v] {
                if let Some(m) = item.as_object_mut() {
                    m.retain(|k, _| names.contains(&k.as_str()));
                }
            }
            for key in names {
                assert!(record["result"].get(key).is_some(), "{key} missing");
            }
        }
        if matches!(
            op,
            "index" | "code_candidates" | "caption" | "partitions" | "graphic_blocks" | "detached"
        ) {
            // 合成用例的外框可沿用整数坐标，按 SDK 中定义的双精度坐标逐项检查。
            let result = &mut record["result"];
            let items = match op {
                "index" | "graphic_blocks" => &mut result["blocks"],
                "code_candidates" => result,
                _ => &mut result[0],
            };
            for item in items.as_array_mut().unwrap() {
                let b: docvortex_pdf::Box4 = serde_json::from_value(item["bbox"].take()).unwrap();
                item["bbox"] = serde_json::json!(b);
            }
        }
        match op {
            "local_inflated_pitch"
            | "inflated_lane_pitch"
            | "exclude_proven_blank_top_under_display_title"
            | "native_header_word_parts" => physical(&mut record["result"], true),
            "numbered_rule_captions" => {
                for row in record["result"].as_array_mut().unwrap() {
                    physical(&mut row[0], true)
                }
            }
            "separate_captioned_rule_groups" => {
                for rule in record["result"]
                    .as_array_mut()
                    .unwrap()
                    .iter_mut()
                    .flat_map(|g| g.as_array_mut().unwrap())
                {
                    for k in ["bbox", "original_bbox", "width"] {
                        physical(&mut rule[k], true)
                    }
                }
            }
            "near_native_table_note" | "bounded_table_caption_annotations" => {
                let value = &mut record["result"];
                let items = if op == "near_native_table_note" {
                    std::slice::from_mut(value)
                } else {
                    value.as_array_mut().unwrap().as_mut_slice()
                };
                for v in items.iter_mut().filter(|v| v.is_object()) {
                    physical(&mut v["bbox"], true);
                    for b in v["line_bboxes"].as_object_mut().unwrap().values_mut() {
                        physical(b, true)
                    }
                }
            }
            _ => {}
        }
        if matches!(
            op,
            "attach_vector_formula_text_numbers" | "join_open_vector_equation_rows"
        ) {
            for candidate in record["result"]["candidates"].as_array_mut().unwrap() {
                physical(&mut candidate["bbox"], true)
            }
        }
        if op == "repair_extreme_local_font_metrics" {
            for field in ["char_repairs", "line_repairs"] {
                for pair in record["result"][field].as_array_mut().into_iter().flatten() {
                    for k in [
                        "source_bbox",
                        "tight_bbox",
                        "origin",
                        "layout_bbox",
                        "ink_bbox",
                        "baseline",
                        "em_height",
                        "confidence",
                        "y_intrusion_ratio",
                    ] {
                        if let Some(v) = pair[1].get_mut(k) {
                            physical(v, true)
                        }
                    }
                }
            }
        }
        if op == "connector_reading_glyphs" {
            // 合成字形容许整数表示坐标，仅将几何映射为双精度，保留方向、行号与源索引的整数约束。
            for glyph in record["result"].as_array_mut().unwrap() {
                for field in ["bbox", "origin", "advance_bbox"] {
                    physical(&mut glyph[field], true);
                }
            }
        }
        if op == "deferred" {
            // 保留原块不动，仅规范新建图块来自模拟路径的浮点几何。
            for item in record["result"]
                .as_array_mut()
                .unwrap()
                .iter_mut()
                .filter(|v| v["type"] == "image" && v.get("_text_lines").is_none())
            {
                let b: docvortex_pdf::Box4 = serde_json::from_value(item["bbox"].take()).unwrap();
                item["bbox"] = serde_json::json!(b)
            }
        }
        if op == "table_blocks" {
            // 上游模拟表体可传入整数框，内部表块的坐标及行高统一为双精度，字符归属仍要求整数。
            for field in ["tables", "annotations"] {
                for block in record["result"][field].as_array_mut().unwrap() {
                    let b: docvortex_pdf::Box4 =
                        serde_json::from_value(block["bbox"].take()).unwrap();
                    block["bbox"] = serde_json::json!(b);
                    for k in ["_local_line_bboxes", "_local_output_line_bboxes"] {
                        if let Some(v) = block.get_mut(k) {
                            let boxes: Vec<docvortex_pdf::Box4> =
                                serde_json::from_value(v.take()).unwrap();
                            *v = serde_json::json!(boxes)
                        }
                    }
                    if let Some(v) = block.get_mut("_line_heights") {
                        let h: Vec<f64> = serde_json::from_value(v.take()).unwrap();
                        *v = serde_json::json!(h)
                    }
                }
            }
        }
        if op == "table_boundary" {
            // 原夹具通过整数字面量构造物理坐标。仅提升框坐标的数值类型，行号和成员顺序仍须严格相等。
            physical(&mut record["result"], false);
            for candidate in record["result"]
                .as_object_mut()
                .unwrap()
                .values_mut()
                .flat_map(|list| list.as_array_mut().unwrap())
            {
                for key in ["local_bbox", "core_bbox"] {
                    physical(&mut candidate[key], true);
                }
                for ann in candidate["annotations"].as_array_mut().unwrap() {
                    for bbox in ann["line_bboxes"].as_object_mut().unwrap().values_mut() {
                        physical(bbox, true);
                    }
                }
            }
        }
        if matches!(op, "regions" | "table_boundary") {
            // Python 内部候选的 score 标注为 float，有些分支直接传入整数。仅转换可无损表示的分数。
            for items in record["result"].as_object_mut().unwrap().values_mut() {
                for item in items.as_array_mut().into_iter().flatten() {
                    if let Some(score) = item["score"].as_i64() {
                        assert!(score.unsigned_abs() <= 1 << 53);
                        item["score"] = serde_json::json!(score as f64);
                    }
                }
            }
        }
        let expected = &record["result"];
        if op == "apply" && expected["diagnostics"].is_null() && v.is_object() {
            v["diagnostics"] = Value::Null
        }
        *stats.entry(op).or_insert(0usize) += 1;
        if failed
            || *expected != v
            || v.is_null()
                && matches!(
                    op,
                    "styles" | "scripts" | "links" | "tokens" | "apply" | "spaces" | "space_lines"
                )
        {
            let n = failures.entry(op).or_insert(0usize);
            *n += 1;
            if *n < 8 {
                println!("{i} {op} {}", diff::difference(expected, &v))
            }
            let mut enc = ZlibEncoder::new(fs::File::create(actual).unwrap(), Compression::fast());
            enc.write_all(&serde_json::to_vec(&v).unwrap()).unwrap();
            enc.finish().unwrap();
        } else {
            if op == "fixture_pages" {
                let folder = root.join("frozen-layouts");
                fs::create_dir_all(&folder).unwrap();
                fs::write(
                    folder.join(format!("{key}.json")),
                    serde_json::to_vec(&v).unwrap(),
                )
                .unwrap();
            }
            if actual.exists() {
                fs::remove_file(actual).unwrap()
            }
        }
    }
    println!("direct {stats:?} failures {failures:?}");
    assert!(!stats.is_empty() && failures.is_empty());
}
