//! 对比 v0.11.2 公开输入以及在真实组行器中测量的 CJK、超链接和公式布局。
use super::*;
use crate::pdf::style::{BODY, FOOTNOTE};
use docvortex_schema::{DocumentMetadata, FileSuffix, MiddleJson, PageInfo};
use serde_json::Value;
use std::{fs, path::Path};

/// 仅在测试中替换上游 _SizedFormulas 使用的几何，不修改排版、断行或缩放逻辑。
fn object_sizes(p: &mut Paragraph, source: &Value) {
    let mut sizes = source.as_array().unwrap().iter();
    for unit in &mut p.units {
        if let Some(obj) = p.faces[unit.face as usize].formula.as_mut() {
            obj.width = sizes.next().unwrap().as_f64().unwrap();
            unit.width = obj.width;
            obj.height = 20.;
            obj.descent = 5.;
        }
    }
    assert!(sizes.next().is_none());
}

/// 每个可见字符和行内对象都必须在相同的行上，不能把整行移到下一列再比较纯文本。
fn compare_lines(p: &Paragraph, expected: &Value, label: &str) {
    let lines = expected.as_array().unwrap();
    assert_eq!(p.lines.len(), lines.len(), "{label} width {}", p.width);
    for (line, reference) in p.lines.iter().zip(lines) {
        let actual: String = p.units[line.range.clone()].iter().map(|u| u.ch).collect();
        assert_eq!(actual, reference["text"], "{label} width {}", p.width);
        let mut objects = reference["images"].as_array().unwrap().iter();
        for i in line.range.clone() {
            let unit = p.units[i];
            if let Some(obj) = &p.faces[unit.face as usize].formula {
                let expected = objects.next().unwrap();
                assert_eq!(i - line.range.start, expected[0].as_u64().unwrap() as usize);
                let scale = line.scaled.filter(|&(j, _)| j == i).map_or(1., |(_, n)| n);
                for (v, field) in [(obj.width, 1), (obj.height, 2), (-obj.descent, 3)] {
                    let delta = v * scale - expected[field].as_f64().unwrap();
                    assert!(
                        delta.abs() < 1e-7,
                        "{label} width {} delta {delta}",
                        p.width
                    );
                }
            }
        }
        assert!(objects.next().is_none(), "{label}");
        let width = reference["width"].as_f64().unwrap();
        assert!(
            (line.width - width).abs() < 1e-7,
            "{label} {:?} width {} != {width}",
            actual,
            line.width
        );
    }
}

/// 同一段落按记录顺序重新测量，尤其检查窄列后返回宽列时的缓存与公式自然尺寸。
#[test]
#[ignore = "需要 dev/cjk_cases.py 从隔离基线取得输入及布局记录"]
fn reference_line_layout() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../output/cjk");
    let cases: Vec<Value> =
        serde_json::from_slice(&fs::read(dir.join("measure.json")).unwrap()).unwrap();
    let middle = MiddleJson::new(
        DocumentMetadata::new(FileSuffix::Docx, None),
        vec![PageInfo::new(0, vec![]).unwrap()],
        true,
        Default::default(),
    )
    .unwrap();
    let mut total = 0;
    for case in &cases {
        let label = case["suite"].as_str().unwrap();
        let mut ctx = Context::new(&middle, None, false);
        let style = Style {
            size: case["size"].as_f64().unwrap(),
            leading: case["leading"].as_f64().unwrap(),
            first: case["indent"].as_f64().unwrap(),
            preserve: case["preserve"].as_bool().unwrap(),
            ..if case["style"] == "wrapping" {
                FOOTNOTE
            } else {
                BODY
            }
        };
        let spans: Vec<InlineSpan> = serde_json::from_value(case["spans"].clone()).unwrap();
        let loc = Location {
            page: 2,
            index: Some(7),
            kind: serde_json::from_value(case["block"].clone()).unwrap(),
        };
        let mut p = Paragraph::new(&mut ctx, loc, &spans, style, None, f64::INFINITY);
        p.anchor = case["anchor"].as_str().map(str::to_owned);
        assert_eq!(p.cjk, case["cjk"].as_bool().unwrap(), "{label}");
        object_sizes(&mut p, &case["formulas"]);
        let widths = p.widths();
        for record in case["reports"].as_array().unwrap() {
            p.wrap(record["width"].as_f64().unwrap());
            compare_lines(&p, &record["lines"], label);
            assert_eq!(widths, p.widths(), "{label}");
            total += 1;
        }
    }
    assert!(cases.len() >= 20 && total >= 30);
    println!("{} paragraphs, {total} measurements", cases.len());
}

/// 公式在混排行末、独占较窄的行和撑满整栏时，后继文本分别按固定版的两种断行语义定位。
#[test]
fn space_after_inline_formula() {
    let middle = MiddleJson::new(
        DocumentMetadata::new(FileSuffix::Docx, None),
        vec![PageInfo::new(0, vec![]).unwrap()],
        true,
        Default::default(),
    )
    .unwrap();
    let mut ctx = Context::new(&middle, None, false);
    let loc = Location {
        page: 0,
        index: Some(0),
        kind: BlockType::Text,
    };
    let long = (0..45)
        .map(|i| format!("x_{i}^2"))
        .collect::<Vec<_>>()
        .join("+");
    for (before, expr, after, width, expected) in [
        ("Here is ", "x", " first words", 52., "first words"),
        (
            "Before ",
            "x_0^2+x_1^2+x_2^2",
            " after words",
            64.,
            "after words",
        ),
        (
            "before long formula ",
            long.as_str(),
            " after long formula",
            crate::pdf::canvas::FRAME[0],
            " after long formula",
        ),
    ] {
        let spans = [
            InlineSpan::text(before),
            InlineSpan::EquationInline {
                content: expr.into(),
            },
            InlineSpan::text(after),
        ];
        let mut p = Paragraph::new(&mut ctx, loc, &spans, BODY, None, width);
        p.wrap(width);
        let end = p.lines.last().unwrap();
        let line: String = p.units[end.range.clone()].iter().map(|u| u.ch).collect();
        assert_eq!(line, expected, "{expr}");
    }
}
