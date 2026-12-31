//! 固定页码协议的索引方向、越界处理和历史格式约束。
use docvortex_common::page_range::*;

/// 绝对范围直接合并，倒数页得到文档页数后再合并。
#[test]
fn selection() {
    assert_eq!(
        normalize_page_range_input(" 4, 2-3, 2,8 ").unwrap(),
        "2-4,8"
    );
    assert_eq!(
        normalize_page_range_input("r3 - r1, 2-4,1").unwrap(),
        "r3-r1,2-4,1"
    );
    assert_eq!(
        parse_page_range("r3-r1,2-4,1", 9).unwrap(),
        [0, 1, 2, 3, 6, 7, 8]
    );
    assert_eq!(expand_page_range("1-r2,r1,11-19", 8).unwrap(), "1-8");
    assert_eq!(format_page_range([6, 5, 1, 1, 8, 2]), "1-2,5-6,8");
    assert_eq!(get_end_page_id(None, 0), -1);
    assert_eq!(get_end_page_id(Some(-1), 2), 1);
    assert_eq!(
        parse_page_range("1-99999999999999999999999", 3).unwrap(),
        [0, 1, 2]
    );
}

/// 求值历史结果时支持旧分隔符，空串代表无结果。
#[test]
fn history() {
    assert_eq!(normalize_result_page_range("1~3,3-7").unwrap(), "1-7");
    assert_eq!(
        parse_page_range_set("1,3~5").unwrap(),
        [1, 3, 4, 5]
            .into_iter()
            .collect::<std::collections::HashSet<_>>()
    );
    assert_eq!(
        count_pages_in_range("1-5000000000,4-9").unwrap(),
        5_000_000_000
    );
    assert_eq!(count_pages_in_range("").unwrap(), 0);
    for s in ["all", "r1"] {
        assert!(normalize_result_page_range(s).is_err());
    }
    for s in ["1~4", "0", "R1", "3-1", "r1-r8", "2- r9", "01", "", "7"] {
        let error = parse_page_range(s, if s.is_empty() { 0 } else { 5 }).unwrap_err();
        assert_eq!(error.code, "page_range_invalid");
        assert_eq!(error.param.as_deref(), Some("page_range"));
    }
    assert!(
        normalize_page_range_input(&"2".repeat(4301))
            .unwrap_err()
            .message
            .ends_with("page number is too large")
    );
}
