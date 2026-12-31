use super::*;
use crate::tests::package;
/// 快速组装不依赖第三方生成器的单页示例。
fn slide(xml: &str) -> Vec<Value> {
    let slide = format!(
        r#"<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main" xmlns:a="{}" xmlns:m="{}" xmlns:r="{}"><p:cSld><p:spTree>{xml}</p:spTree></p:cSld></p:sld>"#,
        opc::DRAW,
        opc::MATH,
        opc::REL_NS
    );
    let data = package(&[
        (
            "ppt/presentation.xml",
            r#"<presentation xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sldIdLst><sldId r:id="s"/></sldIdLst></presentation>"#,
        ),
        (
            "ppt/_rels/presentation.xml.rels",
            r#"<Relationships><Relationship Id="s" Type="u/slide" Target="slides/slide1.xml"/></Relationships>"#,
        ),
        ("ppt/slides/slide1.xml", &slide),
    ]);
    PptxModel
        .predict(&data)
        .unwrap()
        .remove(0)
        .into_iter()
        .map(Value::Object)
        .collect()
}
/// 恢复兼容分支的公式，只读一次；未知 contentPart 则使用可见回退形状。
#[test]
fn alternate_math() {
    let out = slide(
        r#"<AlternateContent><Choice><p:sp><p:txBody><a:p><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></a:p></p:txBody></p:sp></Choice><Fallback><p:sp><p:txBody><a:p><a:r><a:t>duplicate</a:t></a:r></a:p></p:txBody></p:sp></Fallback></AlternateContent>
    <AlternateContent><Choice><p:contentPart/></Choice><Fallback><p:sp><p:txBody><a:p><a:r><a:t>保留</a:t></a:r></a:p></p:txBody></p:sp></Fallback></AlternateContent>"#,
    );
    assert_eq!(out.len(), 2);
    assert_eq!(
        out[0]["content"][0],
        json!({"type":"equation_inline","content":"x"})
    );
    assert_eq!(out[1]["content"][0]["content"], "保留")
}
/// 层级相同且编号连续的两项复用一个列表，显式跳号重新开组。
#[test]
fn numbering_restart() {
    let mut s = String::new();
    for i in [5, 6, 1] {
        s.push_str(&format!(r#"<a:p><a:pPr lvl="2"><a:buAutoNum startAt="{i}"/></a:pPr><a:r><a:t>示例</a:t></a:r></a:p>"#))
    }
    let page = slide(&format!("<p:sp><p:txBody>{s}</p:txBody></p:sp>"));
    assert_eq!(page.len(), 2);
    assert_eq!(page[0]["ilevel"], 0);
    assert_eq!(page[0]["start"], 5);
    assert_eq!(page[0]["content"].as_array().unwrap().len(), 2);
    assert_eq!(page[1]["start"], 1)
}
/// 避免重复叠放区域双重计入背景遮挡面积。
#[test]
fn overlay_area() {
    let rect = [0., 0., 8., 10.];
    assert_eq!(slides::union_area(&[rect, rect, [1., 8., 3., 12.]]), 84.);
    assert!(shapes::skip(Some(rect), &[], [100., 100.]));
    assert!(!shapes::skip(Some([0., 0., 10., 10.]), &[], [100., 100.]))
}
/// 非占位符中按字号提升主副标题，同字号重复时抑制主标题误判。
#[test]
fn sizes() {
    let mut blocks = vec![
        json!({"type":"text","_bold":true,"_size":240}),
        json!({"type":"text","_size":160}),
        json!({"type":"text","_size":200,"_bold":true}),
    ];
    let mut copy = blocks.clone();
    copy.push(copy[0].clone());
    titles::apply(&mut copy, false);
    assert!(copy.iter().all(|v| v["type"] == "text"));
    titles::apply(&mut blocks, true);
    assert_eq!(blocks[0]["level"], 2);
    assert_eq!(blocks[2]["level"], 3);
    assert!(blocks.iter().all(|v| v.get("_size").is_none()))
}
