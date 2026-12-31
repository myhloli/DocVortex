use super::*;
use crate::tests::package;
/// 使用重定向的主部件和相对关系测试读取器。
fn word(content: &str, rels: &str, extra: &[(&str, &str)]) -> Vec<u8> {
    let main = format!(
        r#"<w:document xmlns:w="{}" xmlns:r="{}" xmlns:m="{}"><w:body>{content}</w:body></w:document>"#,
        opc::WORD,
        opc::REL_NS,
        opc::MATH
    );
    let links = format!("<Relationships>{rels}</Relationships>");
    let mut files = vec![
        (
            "_rels/.rels",
            r#"<Relationships><Relationship Id="r0" Type="u/officeDocument" Target="alt/main.xml"/></Relationships>"#,
        ),
        ("alt/main.xml", main.as_str()),
        ("alt/_rels/main.xml.rels", links.as_str()),
    ];
    files.extend_from_slice(extra);
    package(&files)
}
/// 继承链中存在环时仍应用直接关闭属性并保留相邻域目标。
#[test]
fn style_and_field() {
    let data = word(
        r#"<w:p><w:pPr><w:pStyle w:val="Child"/></w:pPr>
    <w:r><w:fldChar w:fldCharType="begin"/></w:r>
    <w:r><w:instrText>HYPERLINK "https://example.com"</w:instrText></w:r>
    <w:r><w:fldChar w:fldCharType="separate"/></w:r>
    <w:r><w:rPr><w:i w:val="false"/></w:rPr><w:t>正文</w:t></w:r>
    <w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
        r#"<Relationship Id="s" Type="u/styles" Target="styles.xml"/>"#,
        &[(
            "alt/styles.xml",
            r#"<styles><style type="paragraph" styleId="Child"><basedOn val="Heading1"/><rPr><i/></rPr></style><style type="paragraph" styleId="Heading1"><basedOn val="Child"/><rPr><b/></rPr></style></styles>"#,
        )],
    );
    let b = &DocxModel.predict(&data).unwrap()[0][0];
    assert_eq!(b["type"], "paragraph_title");
    assert_eq!(b["level"], 2);
    assert_eq!(b["content"][0]["url"], "https://example.com");
    assert_eq!(b["content"][0]["content"][0]["styles"], json!(["bold"]));
}
/// 仅显式可见脚注占用编号，表格不会生成跳回单元格的伪锚点。
#[test]
fn note_in_table() {
    let data = word(
        r#"<w:p><w:del><w:r><w:footnoteReference w:id="7"/></w:r></w:del></w:p>
    <w:tbl><w:tr><w:tc><w:p><w:r><w:t>点</w:t><w:footnoteReference w:id="3"/></w:r></w:p></w:tc></w:tr></w:tbl>"#,
        r#"<Relationship Id="n" Type="u/footnotes" Target="f.xml"/>"#,
        &[(
            "alt/f.xml",
            r#"<footnotes><footnote id="3"><p><r><t>可见</t></r></p></footnote><footnote id="7"><p><r><t>已删除</t></r></p></footnote></footnotes>"#,
        )],
    );
    let pages = DocxModel.predict(&data).unwrap();
    assert_eq!(pages[0].len(), 2);
    assert_eq!(
        pages[0][0]["content"],
        r##"<table><tr><td><p>点<a href="#footnote-1"><sup>[1]</sup></a></p></td></tr></table>"##
    );
    assert_eq!(
        pages[0][1]["content"],
        json!([{"type":"text","content":"[1] 可见"}])
    );
}
/// 一千二百节共享同一页眉，重复调用保持独立。
#[test]
fn inherited_header() {
    let text = format!(
        r#"<w:p><w:pPr><w:sectPr><w:headerReference w:type="default" r:id="h"/></w:sectPr></w:pPr><w:r><w:t>首页</w:t></w:r></w:p>{}<w:sectPr/>"#,
        "<w:p><w:pPr><w:sectPr/></w:pPr></w:p>".repeat(1199)
    );
    let data = word(
        &text,
        r#"<Relationship Id="h" Type="u/header" Target="h.xml"/>"#,
        &[("alt/h.xml", "<hdr><p><r><t>通用页眉</t></r></p></hdr>")],
    );
    let pages = DocxModel.predict(&data).unwrap();
    assert_eq!(pages.len(), 1201);
    assert!(pages.iter().all(|p| p.last().unwrap()["type"] == "header"));
    assert_eq!(
        DocxModel.predict(b"missing").unwrap_err().format,
        Some(FormatException::NotZipFile)
    );
    assert_eq!(
        DocxModel.predict(&word("<w:sectPr/>", "", &[])).unwrap(),
        vec![Vec::<serde_json::Map<String, Value>>::new()]
    );
}
/// 兼容公式分支只保留一个最高优先级结果；外部图片关系不触发资源读取。
#[test]
fn choice_and_fallback() {
    let data = word(
        r#"<w:p><w:r><w:t>前</w:t></w:r><AlternateContent>
    <Choice><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></Choice>
    <Fallback><w:drawing><blip xmlns="http://schemas.openxmlformats.org/drawingml/2006/main" r:embed="img"/></w:drawing></Fallback>
    </AlternateContent><w:r><w:t>后</w:t></w:r></w:p>"#,
        r#"<Relationship Id="img" Type="u/image" TargetMode="External" Target="file:///unexpected"/>"#,
        &[],
    );
    let pages = DocxModel.predict(&data).unwrap();
    assert_eq!(pages[0].len(), 1);
    assert_eq!(
        pages[0][0]["content"][1],
        json!({"type":"equation_inline","content":"x"})
    );
}

/// 段首独立空白 run 被丢弃后，原公式的偏移不再可靠；同一 run 内的空白仍然可信。
#[test]
fn separate_leading_space_invalidates_formula_offsets() {
    let data = word(
        r#"<w:p><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath><w:r><w:t> </w:t></w:r><w:r><w:t>+</w:t></w:r></w:p>
           <w:p><m:oMath><m:r><m:t>y</m:t></m:r></m:oMath><w:r><w:t> +</w:t></w:r></w:p>"#,
        "",
        &[],
    );
    let pages = DocxModel.predict(&data).unwrap();
    assert_eq!(
        pages[0][0]["content"],
        json!([{"type":"text","content":"+"}])
    );
    assert_eq!(
        pages[0][1]["content"],
        json!([{"type":"equation_inline","content":"y"},{"type":"text","content":" +"}])
    );
}

/// 旧版只对顶层且行数对齐的表格补公式。内层表格不能单独重启补写，后续同级表格不受影响。
#[test]
fn nested_table_keeps_original_cells_and_next_table_injects_math() {
    let math = "<m:oMath><m:r><m:t>x</m:t></m:r></m:oMath>";
    let data = word(
        &format!(
            "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>外</w:t></w:r>{math}</w:p>
             <w:tbl><w:tr><w:tc><w:p><w:r><w:t>内</w:t></w:r>{math}</w:p></w:tc></w:tr></w:tbl>
             <w:p/></w:tc></w:tr></w:tbl>
             <w:tbl><w:tr><w:tc><w:p><w:r><w:t>邻</w:t></w:r>{math}</w:p></w:tc></w:tr></w:tbl>"
        ),
        "",
        &[],
    );
    let pages = DocxModel.predict(&data).unwrap();
    assert_eq!(pages[0].len(), 2);
    assert_eq!(
        pages[0][0]["content"],
        "<table><tr><td><p>外</p><table><tr><td><p>内</p></td></tr></table></td></tr></table>"
    );
    assert_eq!(
        pages[0][1]["content"],
        "<table><tr><td><p>邻<eq>x</eq></p></td></tr></table>"
    );
}
