//! 常用 Span 构造、跨行连接、字符投影、公式和几何的独立 SDK 验收。
use docvortex_common::{
    content::{inline::*, spans::*, text::*},
    geometry::*,
    unicode::*,
};
use docvortex_schema::{InlineSpan, InlineStyle::*, parse_inline_spans};
use serde_json::json;

/// 轻量构造保持样式顺序，缺少链接时保留文字，合法链接过滤嵌套链接。
#[test]
fn append_raw() {
    let mut out = text_spans("abc", &[Italic, Bold, Italic]);
    append_text_span(&mut out, "d", &[Bold, Italic]);
    append_equation_span(&mut out, " x_1 ");
    append_code_span(&mut out, "  a ");
    append_hyperlink_span(&mut out, text_spans("空", &[]), None);
    extend_inline_spans(&mut out, text_spans("链接", &[]));
    let mut nested = text_spans("有效", &[]);
    append_hyperlink_span(&mut nested, text_spans("嵌套", &[]), Some("foo"));
    append_hyperlink_span(&mut out, nested, Some(" #文档 "));
    append_code_span(&mut out, "");
    append_equation_span(&mut out, "\t");
    assert_eq!(out.len(), 5);
    assert_eq!(
        out[0],
        json!({"type":"text","content":"abcd","styles":["bold","italic"]})
    );
    assert_eq!(out[3], json!({"type":"text","content":"空链接"}));
    assert_eq!(
        out[4],
        json!({"type":"hyperlink","content":[{"type":"text","content":"有效"}],"url":"#文档"})
    );
    assert_eq!(inline_span_plain_text(&out), "abcdx_1  a 空链接有效");
    assert_eq!(
        inline_plain_text(&parse_inline_spans(json!(out)).unwrap()),
        inline_span_plain_text(&out)
    );
}

/// 只对可以编辑的文字叶子断词，不写回代码和公式。
#[test]
fn boundaries() {
    for (a, b, want) in [
        ("inter-", "national", "international"),
        ("GLGE-", "difficult", "GLGE-difficult"),
        ("上", "一页", "上一页"),
        ("월", "요일", "월 요일"),
        ("1–", "2", "1–2"),
        ("中<b>", "English", "中<b>English"),
        ("hello", ",", "hello,"),
        ("open-", "source", "open-source"),
    ] {
        assert_eq!(merge_text_line_contents([a, b]), want);
        let combined = join_inline_spans([vec![InlineSpan::text(a)], vec![InlineSpan::text(b)]]);
        assert_eq!(inline_plain_text(&combined), want);
    }
    assert_eq!(
        merge_text_line_contents(["http", "s://exa", "mple.com", "www.example.com"]),
        "https://example.com www.example.com"
    );
    assert_eq!(
        build_tagged_formula_content(r"\[ a \]", "（２）").unwrap(),
        r"a\tag{2}"
    );
    assert_eq!(full_to_half_exclude_marks("Ｄ：５"), "D：5");
    assert_eq!(category('\u{0300}'), "Mn");
    assert_eq!(combining('\u{0300}'), 230);
    assert!(is_digit('²') && !is_decimal('²'));
    assert!(is_space('\u{1c}') && !is_printable('\u{1c}'));
}

/// 测试点集包围框、贴边、倒置矩形及不同量级的欧氏距离。
#[test]
fn coordinates() {
    let a = [12.4, -5.5, 128.3, 110.3];
    assert_eq!(
        normalize_to_int_bbox(a, Some([100, 120])),
        Ok(Some([12, 0, 120, 100]))
    );
    assert_eq!(
        normalize_to_int_bbox(BoxInput::Flat(&[0., 1., 2., 3., 4., 5., 2., 0.]), None),
        Ok(Some([0, 0, 4, 5]))
    );
    assert!(normalize_bbox(Some([1., 1., 1., 2.])).is_none());
    assert_eq!(normalize_quarter_turn_angle(-90.9), 270);
    assert_eq!(
        convert_bbox(Some(a), Space::Point, Space::Point, [120., 100.], 1., true),
        Some([12.4, 0., 120., 100.])
    );
    assert_eq!(bbox_distance([0., 0., 1., 1.], [1., 0., 2., 1.]), 0.);
    assert_eq!(hypot(3., 4.), 5.);
    assert_eq!(hypot(1e-310, 0.), 1e-310);
    assert!(hypot(f64::MAX, 0.1).is_finite());
}

/// 退化几何与非法像素坐标是两类返回值，任一点的 NaN 不应被相邻有限值覆盖。
#[test]
fn pixel_bounds_invalid_coordinates() {
    use docvortex_schema::FormatException;
    assert_eq!(normalize_to_int_bbox(BoxInput::Points(&[]), None), Ok(None));
    assert_eq!(
        normalize_to_int_bbox([-4., 0., -1., 1.], Some([10, 10])),
        Ok(None)
    );
    for n in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let expected = if n.is_nan() {
            None
        } else {
            Some(FormatException::OverflowError)
        };
        let text = if n.is_nan() {
            "cannot convert float NaN to integer"
        } else {
            "cannot convert float infinity to integer"
        };
        for frame in [
            BoxInput::Rectangle([n, 0., 2., 2.]),
            BoxInput::Points(&[[0., 0.], [n, 3.], [2., 2.]]),
            BoxInput::Flat(&[0., 0., 2., 2., 3., n, 1., 2.]),
        ] {
            let error = normalize_to_int_bbox(frame, Some([10, 10])).unwrap_err();
            assert_eq!(error.format, expected);
            assert_eq!(error.message, text);
        }
    }
}
