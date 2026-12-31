//! 验证公式去标签、可移植展示、MathML 回读和不同写入器的原生表示与回退。
use super::*;
use docvortex_common::content::{mathml::mathml_to_latex, tex::portable_display};
use serde_json::{Value, json};
use std::{fs, path::PathBuf};

/// 结构化失败必须留给调用方回退，在公式中不得写入错误节点。
#[test]
fn boundaries() {
    for latex in [
        r"\newcommand{\x}{1}\x",
        r"\dmodel{x}",
        r"\text{\label{x}}",
        r"\label{x}",
        r"x\label{{a}}",
    ] {
        assert!(mathml(latex, true).is_err(), "{latex}");
        assert!(omml(latex, true).is_err(), "{latex}");
        assert!(vector(latex, false, 11.0, "#000000").is_err(), "{latex}")
    }
    assert!(
        omml(r"\sqrt{x}", false)
            .unwrap()
            .contains(r#"<m:degHide m:val="1"/>"#)
    );
    assert!(omml("^{2}", false).unwrap().contains('\u{200b}'));
    assert!(omml(r"\int_{}^{} x + E_{}", false).is_ok());
    for input in [r"\bar p", r"\vec{u}"] {
        assert!(omml(input, false).unwrap().contains("<m:groupChr>"));
    }
    assert!(
        !omml(r"\int_{}^{} x + E_{}", false)
            .unwrap()
            .contains("<m:sub>")
    );
    let math = mathml(r"\begin{eqnarray*}x&=&a+b\\ y&=&c\end{eqnarray*}", true).unwrap();
    assert_eq!(math.matches("<mtr>").count(), 2);
    assert_eq!(math.matches("<mtd").count(), 6);
    assert!(mathml("x", false).unwrap().contains("display=\"inline\""));
}
/// 记录每种原生 XML 的可见叶节点和结构，便于逐项复核写入器差异。
fn checked(xml: FormulaResult<String>) -> Value {
    match xml {
        Ok(text) => {
            let doc = roxmltree::Document::parse(&text).unwrap();
            let visible = doc
                .descendants()
                .filter(|n| n.is_text())
                .filter_map(|n| n.text())
                .collect::<String>();
            json!({"text":visible,"xml":text})
        }
        Err(error) => json!({"error":error}),
    }
}
/// 冻结每次原生接受或回退的决定，单列原文输出与已通过公式的写入器语义差异。
#[test]
#[ignore = "先执行 dev/formula_reference.py"]
fn reference() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../output/exports");
    let source: Value =
        serde_json::from_slice(&fs::read(root.join("formulas.json")).unwrap()).unwrap();
    let formulas = source["formulas"].as_array().unwrap();
    let tags = source["tags"].as_array().unwrap();
    let folder = root.join("math-svg");
    fs::create_dir_all(&folder).unwrap();
    let mut differences = vec![];
    let mut visible = vec![];
    let mut verified = vec![];
    let mut candidates = vec![];
    let mut readbacks = 0;
    for pair in tags {
        if json!(split_formula_tag(pair[0].as_str().unwrap())) != pair[1] {
            differences.push(json!(["tag", pair]))
        }
    }
    for (i, r) in formulas.iter().enumerate() {
        let s = r["latex"].as_str().unwrap();
        let input = match mathml_source(s) {
            Ok(v) => json!(v),
            Err(e) => json!({"error":"ValueError","message":e}),
        };
        if input != r["source"] {
            differences.push(json!([i, "source", input]))
        }
        let portable = portable_display(s);
        if json!(portable) != r["portable"] {
            differences.push(json!([i, "portable", portable]))
        }
        if let Some(xml) = r["mathml"]["xml"].as_str() {
            let doc = roxmltree::Document::parse(xml).unwrap();
            let actual = mathml_to_latex(doc.root_element());
            if json!(actual) != r["mathml"]["read"] {
                differences.push(json!([i, "readback", actual]))
            }
            readbacks += 1;
        }
        let svg = match vector(s, false, 11.0, "#1f2937") {
            Ok(svg) => {
                let file = format!("{i:03}.svg");
                fs::write(folder.join(&file), &svg).unwrap();
                json!({"file":file})
            }
            Err(e) => json!({"error":e}),
        };
        let candidate =
            json!({"mathml":checked(mathml(s,true)),"omml":checked(omml(s,true)),"pdf":svg});
        for name in ["mathml", "omml", "pdf"] {
            let a = &r[name];
            let b = &candidate[name];
            if a["error"].is_null() != b["error"].is_null() {
                differences.push(json!([i, name, a["error"], b["error"]]));
            } else if a["text"] != b["text"] {
                let read = |v: &Value| {
                    let tree = roxmltree::Document::parse(v["xml"].as_str().unwrap()).unwrap();
                    let mut out = String::new();
                    for node in tree.descendants() {
                        if node.is_text() {
                            out.push_str(node.text().unwrap())
                        }
                        if node.tag_name().name() == "chr"
                            && node
                                .parent_element()
                                .is_some_and(|p| p.tag_name().name() == "naryPr")
                        {
                            out.push_str(
                                node.attribute((
                                    "http://schemas.openxmlformats.org/officeDocument/2006/math",
                                    "val",
                                ))
                                .unwrap(),
                            )
                        }
                    }
                    out
                };
                let before = read(a);
                let after = read(b);
                if before == after {
                    verified.push(json!([i, name, "operator in naryPr", before]))
                } else if matches!(
                    s,
                    r"\genfrac{}{}{0pt}{}{a}{b}+\genfrac{}{}{0pt}{}{c}{d}"
                        | r"\begin{matrix}{a}\\{b}\end{matrix}+\begin{matrix}{c}\\{d}\end{matrix}"
                ) && before == "ab+d"
                    && after == "ab+cd"
                {
                    let tree = roxmltree::Document::parse(b["xml"].as_str().unwrap()).unwrap();
                    let row_name = if name == "omml" { "mr" } else { "mtr" };
                    let cols = tree
                        .descendants()
                        .filter(|n| n.tag_name().name() == row_name)
                        .map(|n| {
                            n.descendants()
                                .filter(|x| x.is_text())
                                .filter_map(|x| x.text())
                                .collect::<String>()
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(cols, ["a", "b", "c", "d"]);
                    verified.push(json!([i, name, "matrix c preserved", before, after, cols]))
                } else {
                    visible.push(json!([i, name, before, after]))
                }
            }
        }
        candidates.push(candidate)
    }
    fs::write(
        root.join("formulas-rust.json"),
        serde_json::to_vec(&candidates).unwrap(),
    )
    .unwrap();
    let report = json!({"formulas":formulas.len(),"tags":tags.len(),"readbacks":readbacks,"decisions":differences,"visible":visible,"verified":verified});
    fs::write(
        root.join("formulas-report.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    assert!(
        formulas.len() >= 142
            && tags.len() >= 148
            && readbacks >= 122
            && differences.is_empty()
            && visible.is_empty(),
        "{} decision differences, {} visible",
        differences.len(),
        visible.len()
    )
}

/// 核对旧读端会区分的命令、字面运算符、空脚标与行内上下限位置。
#[test]
fn presentation_roundtrip() {
    let source = r"x\pm y+\infty\partial z\cdot E_{}+÷\div \sum_{n=0}^{m}x";
    let xml = mathml(source, false).unwrap();
    let doc = roxmltree::Document::parse(&xml).unwrap();
    let text = mathml_to_latex(doc.root_element()).unwrap();
    assert_eq!(
        text,
        r"x±y+\infty \partial z\cdot {E}_{}+÷\div {\sum }_{n=0}^{m}x"
    );
    assert!(
        mathml(r"\sum_{a}^{b}x", true)
            .unwrap()
            .contains("<munderover>")
    );
}

/// 未定义的数学宏不能被写入器自带的扩展覆盖。明确可读的字体、重音和间距按旧读端往返。
#[test]
fn style_and_fallback() {
    for source in [r"\abs{x}", r"\R^d", r"\norm{S}"] {
        assert!(
            mathml(source, false).is_err()
                && omml(source, false).is_err()
                && vector(source, true, 11., "#000").is_err()
        );
    }
    let aligned = r"\begin{equation}\begin{aligned}x&=1\\y&=2\end{aligned}\end{equation}";
    assert!(mathml(aligned, true).is_err() && omml(aligned, true).is_err());
    assert!(mathml_for_layout(aligned, true).is_ok());
    let xml = mathml(r"\mathcal{C}\in\mathbb{R}", false).unwrap();
    assert!(xml.contains("𝒞") && xml.contains('ℝ'));
    assert!(
        omml(r"\hat{x}+\overline{\tilde y}", false)
            .unwrap()
            .matches("<m:limUpp>")
            .count()
            >= 2
    );
    let word = omml(r"\texttt{wise}\;\text{other}", false).unwrap();
    assert!(word.contains("monospace") && word.contains("other"));
}
