//! 表格结构边界与固定版本的逐字段验收。
use super::*;
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

/// 继承单元格保留原行范围，虚拟列不伪造来源。
#[test]
fn inherited() {
    let state=build_table_state_from_html(r#"<table><tr><td rowspan="3" colspan="2">Group<img src="image.png"/></td><td>A</td></tr><tr><td>B</td></tr><tr><td>C</td></tr></table>"#,5).unwrap();
    let last = build_row_rendered_cell_segments(&state, -1, None);
    assert_eq!(
        last[0],
        RenderedCellSegment {
            text: "Group".into(),
            start_col: 0,
            end_col: 2,
            has_non_text_content: true,
            start_row: Some(0),
            end_row: Some(3)
        }
    );
    assert_eq!(last[1].text, "C");
    let initial = Occupied::from([(0, [0].into()), (1, [0].into())]);
    let v = build_row_rendered_cell_segments(&state, 1, Some(&initial));
    assert_eq!(v[0].start_row, None);
    assert_eq!(v[0].end_row, None);
    assert_eq!(v[1].start_col, 1);
}
/// 大跨度输入不按虚构尺寸分配网格，非法跨度或算术溢出不参与合并。
#[test]
fn untrusted_spans() {
    for width in ["bad", "-1", "18446744073709551615"] {
        let html = format!("<table><tr><td colspan='{width}'>x</td><td>y</td></tr></table>");
        assert!(build_table_state_from_html(&html, 5).is_none());
    }
    let state = build_table_state_from_html(
        "<table><tr><td colspan='2000000000' rowspan='3000000000'>x</td></tr></table>",
        5,
    )
    .unwrap();
    assert_eq!(state.total_cols, 2_000_000_000);
    assert_eq!(state.grid.segments[0].len(), 1)
}
/// 重放原版表体、行区间、标题跨度、边界宽度与结构决策。
#[test]
#[ignore = "需先运行 dev/table_reference.py"]
fn reference() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../output/postprocess");
    let raw: Value = serde_json::from_slice(&fs::read(root.join("tables.json")).unwrap()).unwrap();
    let mut states = vec![];
    let mut differences = vec![];
    let initial = Occupied::from([(0, [0, 1].into()), (1, [0, 1].into())]);
    let mut cases = 0;
    for (i, item) in raw[0].as_array().unwrap().iter().enumerate() {
        let state = build_table_state_from_html(item[0].as_str().unwrap(), 5);
        let expected = &item[1];
        if let Some(s) = &state {
            if json!(s.total_cols) != expected[0] || json!(s.row_effective_cols) != expected[1] {
                differences.push(json!([i, "shape", s.total_cols, expected[0]]))
            }
            if let Some(rows) = expected[2].as_array() {
                for r in rows {
                    let n = r[0].as_i64().unwrap() as isize;
                    cases += 1;
                    let got = json!([
                        n,
                        calculate_row_rendered_segments(s, n),
                        build_row_rendered_cell_segments(s, n, None),
                        build_row_rendered_cell_segments(s, n, Some(&initial)),
                        expand_header_count_by_rowspan(s, n)
                    ]);
                    if got != *r {
                        differences.push(json!([i, n, "detail", r, got]))
                    }
                }
            }
        } else if !expected.is_null() {
            differences.push(json!([i, "parse"]))
        }
        states.push(state)
    }
    let pairs = raw[1].as_array().unwrap();
    for item in pairs {
        let (Some(a), Some(b)) = (
            &states[item[0].as_u64().unwrap() as usize],
            &states[item[1].as_u64().unwrap() as usize],
        ) else {
            continue;
        };
        let headers = json!(detect_table_headers(a, b, 5));
        let mut flags = vec![can_merge_by_structure(a, b, None, None)];
        flags.extend([0.45, 0.546, 0.55, 0.556, 1.25].map(|w| {
            can_merge_by_structure(a, b, Some([0., 0.1, w, 0.8]), Some([0., 0.05, 0.5, 0.97]))
        }));
        if item[2] != headers || item[3] != json!(flags) {
            differences.push(json!(["pair", item, headers, flags]))
        }
    }
    fs::write(root.join("table-report.json"),serde_json::to_vec_pretty(&json!({"inputs":states.len(),"positions":cases,"pairs":pairs.len(),"differences":differences})).unwrap()).unwrap();
    assert_eq!(states.len(), 686);
    assert!(differences.is_empty(), "{} differences", differences.len())
}
