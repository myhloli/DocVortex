//! 八页来自 DocVortex v0.11.5 的 test_native_pdf_table_fill_boundary.py，按参数顺序合并。
use docvortex_flash::{prepare_table_page, recover_table_region};
use docvortex_pdf::PdfDocument;

/// 正例改变列宽、位置和字号，反例依次移除底色、移除表头色块、消除跨行或让文字穿线。
#[test]
fn shared_fill_boundary() {
    let pdf = PdfDocument::open(&include_bytes!("fixtures/filled.pdf")[..]).unwrap();
    assert_eq!(pdf.page_count(), 8);
    for i in 0..8 {
        let page = prepare_table_page(&pdf.page(i).unwrap(), Default::default()).unwrap();
        let left = if i == 2 { 48. } else { 18. };
        let right = left + if i == 1 { 320. } else { 240. };
        let result = recover_table_region(&page, [left, 50., right, 200.], 0)
            .unwrap()
            .unwrap();
        let html = result.html;
        assert_eq!(html.matches("A-000").count(), 1);
        if i < 4 {
            assert_eq!(
                html,
                concat!(
                    r#"<table><tbody><tr><td colspan="2">Product</td><td rowspan="2">Series</td><td rowspan="2">Stock</td></tr>"#,
                    r#"<tr><td>ID</td><td>Price</td></tr><tr><td>A-000</td><td>10</td><td rowspan="3">Blue</td><td>7</td></tr>"#,
                    "<tr><td>A-001</td><td>11</td><td>6</td></tr><tr><td>A-002</td><td>12</td><td>5</td></tr></tbody></table>"
                ),
                "page {}",
                i + 1
            );
        } else {
            assert_eq!(html.matches("<tr>").count(), 4);
            assert!(html.contains(r#"<td rowspan="4">Series Blue</td>"#));
        }
    }
}
