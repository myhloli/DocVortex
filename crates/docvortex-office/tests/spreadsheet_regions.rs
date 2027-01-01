//! v0.11.5 的 test_native_spreadsheet_regions._CASES 与 native_nonpdf_54.json.gz 中
//! regions[name] 合并为 [输入, 自动选择, 固定间隔]。期望值来自旧的独立参考实现。
use docvortex_core::spreadsheet_regions::{
    ConnectedRegion, Position, RegionInput, SpanRecord, discover_connected_regions, select_regions,
};
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Input {
    starts: Vec<Position>,
    points: Vec<Position>,
    rectangles: Vec<[i64; 4]>,
    semantic: Vec<Position>,
    spans: Vec<SpanRecord>,
    max_row: i64,
    max_col: i64,
}

type Region = (Vec<Position>, [i64; 4]);
type Candidate = (i64, f64, Vec<Region>, Value);
type Trace = (i64, f64, Vec<Region>, Vec<usize>, Vec<Candidate>);
type Case = (Input, Trace, BTreeMap<i64, Vec<Region>>);

/// 只消除单个区域内的坐标顺序差异，保留区域顺序、重复坐标和边界。
fn normalize(regions: &[ConnectedRegion]) -> Vec<Region> {
    regions
        .iter()
        .map(|r| {
            let mut points = r.cells.clone();
            points.sort_unstable();
            assert!(points.windows(2).all(|w| w[0] != w[1]));
            (points, [r.row_start, r.row_end, r.col_start, r.col_end])
        })
        .collect()
}

/// 对每个旧输入检查六个固定间隔、三档候选及最终筛选，浮点评分逐位比对。
#[test]
fn frozen_spreadsheet_regions() {
    let cases: BTreeMap<String, Case> = serde_json::from_reader(GzDecoder::new(
        &include_bytes!("fixtures/regions.json.gz")[..],
    ))
    .unwrap();
    assert_eq!(cases.len(), 115);
    for (name, (data, (gap, penalty, regions, kept, candidates), fixed)) in cases {
        let input = RegionInput {
            starts: data.starts,
            content_points: data.points,
            content_rectangles: data.rectangles,
            semantic_positions: data.semantic,
            spans: data.spans,
            max_row: data.max_row,
            max_col: data.max_col,
        };
        assert_eq!(fixed.len(), 6);
        for distance in [-3, -1, 0, 1, 2, 5] {
            let actual = discover_connected_regions(&input, distance).unwrap();
            assert_eq!(
                normalize(&actual),
                fixed[&distance],
                "{name} gap={distance}"
            );
        }
        let result = select_regions(input, None, true, true).unwrap();
        assert_eq!(result.gap_tolerance, gap, "{name}");
        assert_eq!(result.penalty.to_bits(), penalty.to_bits(), "{name}");
        assert_eq!(result.kept_indices, kept, "{name}");
        assert_eq!(normalize(&result.regions), regions, "{name}");
        assert_eq!(result.candidates.len(), 3);
        assert_eq!(candidates.len(), 3);
        for (actual, (gap, score, areas, summary)) in result.candidates.iter().zip(candidates) {
            assert_eq!(actual.gap_tolerance, gap, "{name}");
            assert_eq!(
                actual.penalty.to_bits(),
                score.to_bits(),
                "{name} gap={gap}"
            );
            assert_eq!(normalize(&actual.regions), areas, "{name} gap={gap}");
            let s = &actual.summary;
            assert_eq!(
                json!({
                    "real_singleton_ratio": s.real_singleton_ratio,
                    "weighted_blank_ratio": s.weighted_blank_ratio,
                    "interior_blank_line_ratio": s.interior_blank_line_ratio,
                    "sparse_large_table_ratio": s.sparse_large_table_ratio,
                    "severe_separator_count": s.severe_separator_count,
                    "row_overlap_excess_ratio": s.row_overlap_excess_ratio
                }),
                summary,
                "{name} gap={gap}"
            );
        }
    }
}
