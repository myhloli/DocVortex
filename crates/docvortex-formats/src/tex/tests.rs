use super::*;

/// 成功展开的算式不留后门字段或宏声明，外部引用保持可读但不访问磁盘。
#[test]
fn portable_and_inert() {
    let body=br"\documentclass{article}\newcommand{\RR}{\mathbb{R}}\begin{document}A $x\in\RR$ \input{/tmp/a} B\end{document}";
    let (raw, _, notes) = convert_tex(body).unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code, "tex_external_reference");
    assert_eq!(
        json!(raw),
        json!([[{"type":"text","content":[
            {"type":"text","content":"A "},{"type":"equation_inline","content":r"x\in\mathbb{R}"},
            {"type":"text","content":" "},{"type":"code_inline","content":r"\input{/tmp/a}"},{"type":"text","content":" B"}
        ]}]])
    );
}

/// 严格解析所需参数时不能吞掉文档结尾，出错退回整段源码。
#[test]
fn missing_argument() {
    let source = "\u{feff}\\begin{document}a\r\n\\textbf\\end{document}";
    let (raw, _, notes) = convert_tex(source.as_bytes()).unwrap();
    assert_eq!(notes[0].code, "tex_parse_failed");
    assert_eq!(
        raw[0][0]["content"],
        "\\begin{document}a\n\\textbf\\end{document}"
    );
    assert_eq!(raw[0][0]["guess_lang"], "latex");
}

/// 区分解码失败、可回退语法和预算，不把超深内容放进代码块。
#[test]
fn constraints() {
    for s in [b"\0", b"\xff"] {
        assert_eq!(convert_tex(s).unwrap_err().code, "open_failed");
    }
    let deep = format!("{}x{}", "{".repeat(800), "}".repeat(800));
    assert_eq!(
        convert_tex(deep.as_bytes()).unwrap_err().message,
        "TeX input is nested too deeply"
    );
    assert_eq!(
        read_tex_properties(&vec![b'x'; (8 << 20) + 1])
            .unwrap_err()
            .message,
        "TeX source exceeds 8 MiB"
    );
}

/// 章节级别、超链接和表格必须保留相互顺序与结构。
#[test]
fn chapter_links_table() {
    let (raw,_,notes)=convert_tex(br"\chapter{Start}\section{Second}\href{https://example.org}{x}\begin{tabular}{ll}a&b\\c&d\end{tabular}").unwrap();
    assert!(notes.is_empty());
    let [page] = raw.as_slice() else { panic!() };
    assert_eq!(page.len(), 4);
    assert_eq!(page[0]["level"], 2);
    assert_eq!(page[1]["level"], 3);
    assert_eq!(page[2]["content"][0]["url"], "https://example.org");
    assert_eq!(
        page[3]["content"],
        "<table><tbody><tr><td>a</td><td>b</td></tr><tr><td>c</td><td>d</td></tr></tbody></table>"
    );
}
