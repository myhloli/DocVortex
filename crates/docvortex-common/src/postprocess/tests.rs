//! 真实模型与离线单元用例的细粒度差分。外部参考文件只在显式验收时加载。
use super::*;
use crate::content::table::rules::*;
use docvortex_schema::JsonOptions;
use std::{collections::BTreeMap, fs, path::PathBuf};

/// 验证标题号跨页连续，题注引用可回到合法的语义节点。
#[test]
fn flow_index_numbering() {
    let mut pages = vec![
        vec![
            json!({"type":"paragraph_title","is_numbered_style":false,"level":2,"content":[{"type":"text","content":"3 标题"}]}),
        ],
        vec![
            json!({"type":"paragraph_title","is_numbered_style":true,"level":3,"content":[{"type":"text","content":"标题"}],"anchor":"p3"}),
            json!({"type":"image_caption","anchor":"pic","content":[{"type":"text","content":"图一"}]}),
            json!({"type":"index","content":[{"type":"text","anchor":" p3 "},{"type":"text","anchor":"pic"},{"type":"text","anchor":"lost"}]}),
        ],
    ];
    prepare(&mut pages, false);
    assert_eq!(text(&pages[1][0]), "3.1 标题");
    assert_eq!(
        pages[1][2]["content"],
        json!([{"type":"paragraph_title","anchor":"p3","level":3},{"type":"text","anchor":"pic"},{"type":"text"}])
    );
}
/// 页首空白、代码缩进和尾随空白不能被清理逻辑破坏。
#[test]
fn code_and_titles() {
    assert_eq!(
        code_content_clean("\r\n```rust\n\n    return  \r\n```\n"),
        "    return  "
    );
    assert!(!captions::table_prefix("Tables 1"));
    assert!(captions::table_prefix("Table IV.5-B"));
    assert!(!is_table_continuation_text("discontinued"));
    assert!(is_table_continuation_text("销售数据（续表）"));
}
/// 题注与主体使用不同尺寸的框，最终父框覆盖两者，源数据保持原样。
#[test]
fn parent_bounds() {
    let a = json!([{"type":"caption","content":[{"type":"text","content":"图一"}],"bbox":[0.1,0.2,0.4,0.25]},{"type":"image","content":"","bbox":[0.2,0.26,0.8,0.7]}]);
    let blocks: Vec<RawBlock> = serde_json::from_value(a.clone()).unwrap();
    let page = blocks_to_page_info(&blocks, 8, None).unwrap();
    assert_eq!(page.blocks.len(), 1);
    assert_eq!(page.blocks[0].bbox, Some([0.1, 0.2, 0.8, 0.7]));
    assert_eq!(json!(blocks), a);
}
/// 用记录的同一组实参重放，未接入的操作显式记录到单独清单中。
fn replay(op: &str, a: &Value) -> Result<Option<Value>> {
    let read = |key: &str| arr(&a[key]).to_vec();
    let positioned = a["use_bbox"].as_bool();
    let s = a["text"].as_str().unwrap_or_default();
    let value = match op {
        "_bbox_for_calculation" => json!(scale_bbox(raw_bbox(&a["bbox"]).unwrap())),
        "_is_table_caption_prefix" => json!(captions::table_prefix(s)),
        "_is_table_unit_line" => json!(captions::unit_line(s)),
        "_is_likely_footnote_text" => json!(captions::likely_footnote(s)),
        "_matches_continuation_caption_prefix" => json!(matches_continuation_caption_prefix(s)),
        "is_table_continuation_text" => json!(is_table_continuation_text(s)),
        "code_content_clean" => json!(code_content_clean(a["content"].as_str().unwrap_or(""))),
        "fix_office_index_title_blocks" | "fix_office_paragraph_titles" => {
            let mut pages = arr(&a["model_list"])
                .iter()
                .map(|p| arr(p).to_vec())
                .collect::<Vec<_>>();
            if op == "fix_office_index_title_blocks" {
                lists::office_index_titles(&mut pages)
            } else {
                lists::office_titles(&mut pages)
            }
            json!(pages)
        }
        "fix_office_list_blocks" => {
            let mut v = read("list_blocks");
            v.iter_mut().for_each(lists::office_list);
            json!(v)
        }
        "fix_pdf_index_blocks" => {
            let mut v = read("index_blocks");
            for b in &mut v {
                lists::pdf_index(b)?
            }
            json!(v)
        }
        "fix_pdf_list_blocks" => {
            let (mut l, mut t, mut r) = (
                read("list_blocks"),
                read("text_blocks"),
                read("ref_text_blocks"),
            );
            let (count, split) = (l.len(), l.len() + t.len());
            l.append(&mut t);
            l.append(&mut r);
            let membership = lists::list_members(&l);
            lists::attach_lists(&mut l, membership);
            let mut refs = l.split_off(split);
            let mut texts = l.split_off(count);
            for group in [&mut l, &mut texts, &mut refs] {
                group.retain(Value::is_object)
            }
            json!([l, texts, refs])
        }
        "fallback_inline_caption_fragments"
        | "fallback_leading_table_continuation_captions"
        | "fallback_no_bbox_caption_fragments" => {
            let mut v = read("blocks");
            match op {
                "fallback_inline_caption_fragments" => captions::positioned_captions(&mut v),
                "fallback_leading_table_continuation_captions" => {
                    captions::leading_continuations(&mut v)
                }
                _ => captions::flow_captions(&mut v),
            }
            Value::Array(v)
        }
        "regroup_visual_blocks" => json!(visual::regroup(
            &mut read("blocks"),
            positioned.unwrap(),
            None
        )),
        "find_best_visual_parent" => {
            assert!(a["main_type_to_visual_type"].is_null() && a["type_by_index"].is_null());
            let blocks = arr(&a["ordered_blocks"]).iter().collect::<Vec<_>>();
            let pos = |v: &Value| {
                a["position_by_index"][index(v).to_string()]
                    .as_u64()
                    .unwrap() as usize
            };
            let mains = arr(&a["main_blocks"]).iter().map(pos).collect::<Vec<_>>();
            let parent =
                visual::best_parent(&blocks, pos(&a["child_block"]), &mains, positioned.unwrap());
            json!(parent.map(|p| blocks[p]))
        }
        "find_stacked_table_caption_cluster" => {
            let blocks = arr(&a["blocks"]);
            json!(
                captions::stacked(&a["table_block"], blocks)
                    .into_iter()
                    .map(|i| &blocks[i])
                    .collect::<Vec<_>>()
            )
        }
        "is_block_outside_visual_gap" => json!(visual::outside_gap(
            &a["between_block"],
            &a["child_block"],
            &a["main_block"]
        )),
        "can_auto_merge_text_blocks" | "can_auto_merge_ref_text_blocks" => json!(paragraphs::pair(
            &a["current_block"],
            &a["previous_block"],
            op == "can_auto_merge_ref_text_blocks"
        )),
        "merge_table_content" => json!(crate::content::table::merge_table_content(
            &a["previous_table"],
            &a["current_table"]
        )),
        "merge_table" => {
            let mut pages = read("page_info_list");
            crate::content::table::merge_table(&mut pages);
            Value::Array(pages)
        }
        "merge_para_text_blocks" => {
            let mut pages = read("pages");
            paragraphs::merge_para_text_blocks(&mut pages);
            Value::Array(pages)
        }
        "process_page_blocks" => {
            Value::Array(process_page_blocks(read("page_model_list"), positioned)?)
        }
        "process_structure_blocks" => Value::Array(structure::process(
            read("page_model_list"),
            positioned.unwrap(),
        )?),
        "finish_structure_pages" => {
            let mut pages = read("pages");
            structure::finish(&mut pages, Some(&mut a["extension"].clone()))?;
            Value::Array(pages)
        }
        "blocks_to_page_info" => json!(blocks_to_page_info(
            &serde_json::from_value::<Vec<_>>(a["page_model_list"].clone())?,
            a["page_idx"].as_u64().unwrap() as usize,
            positioned
        )?),
        "model_json_to_pages" => json!(model_json_to_pages(
            &ModelJson::from_dict(a["model_json"].clone())?,
            Some(&mut a["structure_extension"].clone())
        )?),
        _ => return Ok(None),
    };
    Ok(Some(value))
}
/// 按首处分歧精确定位路径，大图像不进入比较日志。
fn first_diff(expected: &Value, actual: &Value, path: String) -> Value {
    match (expected, actual) {
        (Value::Array(a), Value::Array(b)) => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                if x != y {
                    return first_diff(x, y, format!("{path}/{i}"));
                }
            }
            json!([path, "length", a.len(), b.len()])
        }
        (Value::Object(a), Value::Object(b)) => {
            for k in a.keys().chain(b.keys()) {
                if a.get(k) != b.get(k) {
                    if let (Some(x), Some(y)) = (a.get(k), b.get(k)) {
                        return first_diff(x, y, format!("{path}/{k}"));
                    }
                    return json!([
                        path,
                        k,
                        if a.contains_key(k) {
                            "missing"
                        } else {
                            "extra"
                        }
                    ]);
                }
            }
            unreachable!()
        }
        _ => json!([
            path,
            expected.to_string().chars().take(220).collect::<String>(),
            actual.to_string().chars().take(220).collect::<String>()
        ]),
    }
}
/// 核验完整 Model 到 Middle 以及所有采样调用，数值转换仅限独立几何函数。
#[test]
#[ignore = "需要预先运行 dev/post_reference.py"]
fn reference() {
    compare_reference("output/postprocess", 104, 2020);
}

/// 检查跨格式真实示例与书签、列表、视觉组触发的额外后处理输入。
#[test]
#[ignore = "需要预先运行 dev/post_reference.py --extra"]
fn reference_extra() {
    compare_reference("output/postprocess/extra", 0, 2241);
}

/// 复用同一套逐字段回放，分别保留最初参照和补充用例的汇总与首个差异。
fn compare_reference(folder: &str, model_count: usize, minimum: usize) {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let target = root.join(folder);
    let load = |name: &str| {
        serde_json::from_slice::<Value>(&fs::read(target.join(name)).unwrap()).unwrap()
    };
    let mut differences = vec![];
    let mut pending = BTreeMap::new();
    let mut checks = BTreeMap::new();
    let mut numeric = vec![];
    let models = load("models.json");
    for item in arr(&models) {
        let key = item[0].as_str().unwrap();
        let model =
            ModelJson::from_json(fs::read(root.join(item[1].as_str().unwrap())).unwrap()).unwrap();
        let source = model.clone();
        let expected = load(&format!("{key}.json"));
        let actual = model_json_to_middle_json(&model)
            .map(|v| v.to_dict(JsonOptions::FULL))
            .unwrap_or_else(|e| json!(e.to_string()));
        assert_eq!(model, source);
        if expected != actual {
            differences.push(json!([key, first_diff(&expected, &actual, String::new())]))
        }
    }
    let errors = load("exceptions.json");
    assert_eq!(arr(&errors).len(), usize::from(model_count == 0));
    for call in arr(&errors) {
        assert_eq!(call[0], "model_json_to_pages");
        assert_eq!(call[3], "ValidationError");
        assert!(call[4].as_str().unwrap().contains("formula_number"));
        // 原始模型可带公式编号，转换为公开块时必须拒绝。单独排除在入口提前拒绝的情况。
        ModelJson::from_dict(call[2]["model_json"].clone()).unwrap();
        let e = replay(call[0].as_str().unwrap(), &call[2]).unwrap_err();
        assert_eq!(e.code, "invalid_data");
    }
    let records = load("operations.json");
    for (i, r) in arr(&records).iter().enumerate() {
        let op = r["op"].as_str().unwrap();
        let Some(actual) = replay(op, &r["args"]).unwrap_or_else(|e| Some(json!(e.to_string())))
        else {
            *pending.entry(op).or_insert(0usize) += 1;
            continue;
        };
        *checks.entry(op).or_insert(0usize) += 1;
        let expected = &r["expected"];
        if expected != &actual {
            if op == "_bbox_for_calculation"
                && raw_bbox(expected).unwrap().map(f64::to_bits)
                    == raw_bbox(&actual).unwrap().map(f64::to_bits)
            {
                numeric.push(json!([i, expected, actual]));
                continue;
            }
            differences.push(json!([
                op,
                i,
                first_diff(expected, &actual, String::new()),
                r["tests"][0]
            ]));
        }
    }
    let report = json!({"models":arr(&models).len(),"rejected":arr(&errors).len(),"operations":checks,"pending":pending,"geometry_integral":numeric,"differences":differences});
    fs::write(
        target.join("report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    assert_eq!(arr(&models).len(), model_count);
    assert!(
        arr(&records).len() >= minimum && pending.is_empty() && differences.is_empty(),
        "differences {}, pending {:?}",
        differences.len(),
        pending
    );
}
