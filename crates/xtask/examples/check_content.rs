//! 公共正文、原始片段、语义片段与坐标的逐操作差分。
use anyhow::{Result, ensure};
use docvortex_common::{
    content::{inline as i, spans as s, text as t},
    geometry as g,
};
use docvortex_schema::{BBox, parse_inline_spans};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fs};

/// 使用相同序号比较，保留所有差异及其输入顺序。
fn check(
    key: &str,
    k: usize,
    expected: &Value,
    actual: Value,
    issues: &mut Vec<Value>,
    total: &mut usize,
) {
    let expected = expected.as_array().unwrap();
    let actual = actual.as_array().unwrap();
    assert_eq!(expected.len(), actual.len());
    for (op, (left, right)) in expected.iter().zip(actual).enumerate() {
        *total += 1;
        if left != right {
            issues.push(json!({"type":key,"case":k,"op":op,"expected":left,"actual":right}));
        }
    }
}

/// 以 JSON 协议比较全部返回值，单精度四边形转为实际储存的浮点值。
fn main() -> Result<()> {
    let data: Value = serde_json::from_slice(&fs::read("output/content-reference.json")?)?;
    let mut issues = vec![];
    let mut total = 0;
    let mut clipped_integers = Vec::new();
    for (k, row) in data["text"].as_array().unwrap().iter().enumerate() {
        let lines: Vec<&str> = row[0]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let (a, b) = (lines[0], lines[1]);
        let actual = json!([
            t::is_hyphen_at_line_end(a),
            t::resolve_text_line_boundary(a, b),
            t::full_to_half(a),
            t::full_to_half_exclude_marks(a),
            t::clean_isolated_formula(a),
            t::normalize_formula_content_for_tag(a),
            t::normalize_formula_tag_content(b),
            t::build_tagged_formula_content(a, b),
            t::merge_text_line_contents(&lines)
        ]);
        check("text", k, &row[1], actual, &mut issues, &mut total);
    }
    for (k, row) in data["spans"].as_array().unwrap().iter().enumerate() {
        let groups = row[0]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| parse_inline_spans(v.clone()))
            .collect::<docvortex_schema::Result<Vec<_>>>()?;
        let raw = row[0][0].as_array().unwrap();
        let (a, b) = (
            row[1].as_i64().unwrap() as isize,
            row[2].as_i64().map(|v| v as isize),
        );
        let parsed = &groups[0];
        let actual = json!([
            i::normalize_inline_spans(parsed.clone()),
            i::inline_plain_text(parsed),
            i::strip_inline_spans(parsed),
            i::slice_inline_spans(parsed, a, b),
            i::join_inline_spans(&groups),
            i::map_text_span_content(parsed, |v| v.replace('a', "").trim().to_owned()),
            i::replace_inline_text(parsed, "简单"),
            s::inline_span_plain_text(raw),
            s::normalize_span_dicts(raw)?,
            s::strip_span_dicts(raw)?,
            s::slice_span_dicts(raw, a, b)?
        ]);
        check("spans", k, &row[3], actual, &mut issues, &mut total);
    }
    for (k, row) in data["geometry"].as_array().unwrap().iter().enumerate() {
        let (a, b, src, dst, clip, scale, angle): (BBox, BBox, String, String, bool, f64, f64) =
            serde_json::from_value(row[0].clone())?;
        let points = [[a[0], a[1]], [a[2], a[3]], [b[0], b[1]], [b[2], b[3]]];
        let d = g::normalize_quarter_turn_angle(angle);
        let actual = json!([
            g::bbox_center(a),
            g::bbox_to_quad(a).map(|p| p.map(f64::from)),
            g::normalize_bbox(Some(a)),
            g::normalize_to_int_bbox(a, Some([100, 120]))?,
            g::normalize_to_int_bbox(g::BoxInput::Points(&points), None)?,
            d,
            g::rotate_bbox(a, 120., 100., d),
            g::convert_bbox(
                Some(a),
                src.parse()?,
                dst.parse()?,
                [120., 100.],
                scale,
                clip
            ),
            g::bbox_relative_pos(a, b),
            g::calculate_overlap_area_2_minbox_area_ratio(a, b),
            g::calculate_overlap_area_in_bbox1_area_ratio(a, b),
            g::bbox_distance(a, b),
            g::bbox_center_distance(a, b)
        ]);
        // BBox 的返回类型是四个 f64。旧版 min 在贴边时返回传入的整型页宽或页高。
        // 单独记录这类返回类型差异，要求四坐标 IEEE 754 位模式完全相同。
        let mut expected = row[1].clone();
        if expected[7] != actual[7] {
            let a: BBox = serde_json::from_value(expected[7].clone())?;
            let b: BBox = serde_json::from_value(actual[7].clone())?;
            ensure!(
                clip && dst == "point" && a.map(f64::to_bits) == b.map(f64::to_bits),
                "geometry case {k}"
            );
            for j in 0..4 {
                if expected[7][j] != actual[7][j] {
                    ensure!(
                        expected[7][j].as_u64() == Some([120, 100][j % 2]) && actual[7][j].is_f64()
                    );
                }
            }
            clipped_integers.push(json!({"case":k,"original":expected[7],"typed":actual[7]}));
            expected[7] = json!(a);
        }
        check("geometry", k, &expected, actual, &mut issues, &mut total);
    }
    let mut summary = BTreeMap::new();
    for row in &issues {
        *summary
            .entry(format!("{}/{}", row["type"], row["op"]))
            .or_insert(0usize) += 1;
    }
    println!(
        "{total} operations, {} differences {summary:?}",
        issues.len()
    );
    fs::write(
        "output/content-report.json",
        serde_json::to_vec_pretty(
            &json!({"operations":total,"differences":issues,"integer_clip_returns":clipped_integers}),
        )?,
    )?;
    ensure!(issues.is_empty());
    Ok(())
}
