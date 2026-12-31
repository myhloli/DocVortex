//! 无外部语料即可执行的 SDK 边界回归。
use docvortex_flash::*;
use docvortex_schema::{InlineStyle as Style, RawBlock};
use serde_json::{Value, json};
/// 构造覆盖完整页面的可写文本块。
fn block(text: &str) -> RawBlock {
    json!({"type":"text","bbox":[0.,0.,1.,1.],"content":text})
        .as_object()
        .unwrap()
        .clone()
}
/// 构造具有单一脚标种子的文字行。
fn script(
    text: &str,
    start: usize,
    end: usize,
    style: Style,
    source_index: i64,
) -> PdfTextScriptLine {
    let bbox = [10., 10., 70., 20.];
    PdfTextScriptLine {
        bbox,
        text: text.to_owned(),
        script_ranges: vec![PdfTextScriptRange {
            start,
            end,
            style,
            bbox,
            stable_body_count: 3,
            formula_region: false,
        }],
        source_index,
        angle: 0,
    }
}
/// 返回应用指定脚标后的跨度以及真实进入正文的诊断。
fn write(text: &str, lines: Vec<PdfTextScriptLine>) -> (Value, Vec<Value>) {
    let ev = PdfTextEvidence {
        page_size: [100., 100.],
        scripts: lines,
        ..Default::default()
    };
    let mut blocks = [block(text)];
    let mut d = vec![];
    apply_text_evidence(&mut blocks, &ev, Some(&mut d)).unwrap();
    let mut second = [block(text)];
    apply_text_evidence(&mut second, &ev, None).unwrap();
    assert_eq!(blocks, second);
    (blocks[0].remove("content").unwrap(), d)
}
#[test]
/// 同一原始连字的两个投影分别被认领为相反脚标时，输出原字且不虚报诊断。
fn ligature_conflict() {
    let (v, d) = write(
        "ﬂ",
        vec![
            script("f", 0, 1, Style::Superscript, 0),
            script("l", 0, 1, Style::Subscript, 1),
        ],
    );
    assert_eq!(v, json!([{"type":"text","content":"ﬂ"}]));
    assert!(d.is_empty())
}
#[test]
/// 只取消重叠位置，两侧独立的上标和下标在输入反序后仍得到相同正文。
fn local_conflict() {
    let mut lines = vec![
        script("a12", 1, 3, Style::Superscript, 0),
        script("23z", 0, 2, Style::Subscript, 1),
    ];
    let (v, d) = write("a123z", lines.clone());
    lines.reverse();
    assert_eq!((v.clone(), d.clone()), write("a123z", lines));
    assert_eq!(d.len(), 2);
    assert_eq!(v[1]["styles"], json!(["superscript"]));
    assert_eq!(v[2], json!({"type":"text","content":"2"}));
    assert_eq!(v[3]["styles"], json!(["subscript"]));
}
#[test]
/// 原生标记仅在声明归属且全部正确闭合时生效；公式和字符串中的标签互不混淆。
fn owned_markup() {
    let mut blocks = [
        block(r"X<sub>1</sub> \(x^2\)"),
        block("X<sub>1</sub>"),
        block("A<sup>B"),
    ];
    blocks[0].insert(PDF_NATIVE_SCRIPT_MARKUP_KEY.into(), true.into());
    blocks[2].insert(PDF_NATIVE_SCRIPT_MARKUP_KEY.into(), true.into());
    apply_text_evidence(&mut blocks, &PdfTextEvidence::default(), None).unwrap();
    assert_eq!(blocks[0]["content"][1]["styles"], json!(["subscript"]));
    assert_eq!(blocks[0]["content"][3]["type"], "equation_inline");
    assert_eq!(blocks[1]["content"][0]["content"], "X<sub>1</sub>");
    assert_eq!(blocks[2]["content"][0]["content"], "A<sup>B");
    assert!(
        blocks
            .iter()
            .all(|b| !b.contains_key(PDF_NATIVE_SCRIPT_MARKUP_KEY))
    );
}
#[test]
/// 相同链接的相邻来源行在公式两侧分别物化，内部样式移除下划线。
fn link_formula() {
    let bbox = [0., 0., 20., 10.];
    let text = "AxB".to_string();
    let links = vec![PdfTextLinkLine {
        bbox,
        text: text.clone(),
        link_ranges: vec![PdfTextLinkRange {
            start: 0,
            end: 3,
            target: "https://example.com".into(),
        }],
        source_index: 0,
    }];
    let styles = vec![PdfTextStyleLine {
        bbox,
        text,
        style_ranges: vec![PdfTextStyleRange {
            start: 0,
            end: 3,
            styles: vec![Style::Bold, Style::Underline],
        }],
        source_index: 0,
    }];
    let ev = PdfTextEvidence {
        links,
        styles,
        page_size: [100., 100.],
        ..Default::default()
    };
    let mut blocks = [block(r"A\(y\)B")];
    apply_text_evidence(&mut blocks, &ev, None).unwrap();
    let v = &blocks[0]["content"];
    assert_eq!(v[0]["type"], "hyperlink");
    assert_eq!(v[0]["content"][0]["styles"], json!(["bold"]));
    assert_eq!(v[1]["content"], "y");
    assert_eq!(v[2]["url"], "https://example.com");
}
#[test]
/// 同基线连接被表格阻断时两行保持独立。
fn table_barrier() {
    let a = Item::new("A".into(), [1., 1., 10., 10.], 0, 0, vec![]);
    let b = Item::new("B".into(), [10., 1., 20., 10.], 0, 1, vec![]);
    let items = vec![a, b];
    let size = [100., 100.];
    assert_eq!(
        merge_text_line_clusters(items.clone(), size, &[]).unwrap()[0].text,
        "AB"
    );
    assert_eq!(
        merge_text_line_clusters(items, size, &[[9., 4., 11., 7.]])
            .unwrap()
            .len(),
        2
    )
}
#[test]
/// OCR 的反向端点、退化点和标点规范化遵循固定接口。
fn ocr_edges() {
    let items = json!([
        [[[11, 2], [18, 9]], ["“ﬂ”", "bad"]],
        [[1, 1], ["no", 1]],
        [[[0, 1], [1]], ["bad", 1]]
    ]);
    assert_eq!(project_table_text(&items, [10, 10]), "\"fl\"");
    assert_eq!(project_table_text(&items, [0, 10]), "");
}
