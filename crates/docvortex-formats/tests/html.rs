//! 通过真实属性读取和普通 HTML 分析入口检验 DOM 空白和文档边界。
use docvortex_formats::html::{HtmlModel, analyze, read_html_properties};
use docvortex_schema::FormatException;

/// 移除连续活动节点时先拼回尾随文本，再执行所在段落的空白折叠。
#[test]
fn discarded_content_returns_tail_to_text() {
    for drop in [
        "<!-- note -->",
        "<script>x</script>",
        "<button>+</button>",
        "<script>x</script><!--y--><input>",
    ] {
        let doc = format!("<p>中\t{drop}  文</p><pre>中\t{drop}  文</pre>");
        let rows = HtmlModel.predict(doc.as_bytes(), None).unwrap();
        assert_eq!(rows[0].len(), 2);
        assert_eq!(rows[0][0]["content"][0]["content"], "中 文");
        assert_eq!(rows[0][1]["content"], "中\t  文");
    }
}

/// 保留未删除的行内边界和数学脚本，不能对整段文本做全局空白替换。
#[test]
fn retained_inline_nodes_keep_their_own_boundaries() {
    let (pages, _, _) = analyze(
        br#"<p>a  <span></span>  b</p><p>a  <script type="math/tex">x=2</script>  b</p>"#,
        None,
    )
    .unwrap();
    assert_eq!(pages[0][0]["content"][0]["content"], "a  b");
    let spans = &pages[0][1]["content"];
    assert_eq!(spans[0]["content"], "a ");
    assert_eq!(spans[1]["type"], "equation_inline");
    assert_eq!(spans[1]["content"], "x=2");
    assert_eq!(spans[2]["content"], " b");
}

/// 只允许首个根声明提供语言。注释与声明可在它之前，实际正文则会创建隐式根。
#[test]
fn explicit_root_attributes_do_not_override_an_implicit_root() {
    for (prefix, expected) in [
        ("<!--a--><!--b-->\n", Some("fr")),
        ("<!doctype html>", Some("fr")),
        ("<html lang='zh'>", Some("zh")),
        ("<html>", None),
        ("before", None),
        ("\0\0", None),
    ] {
        let data = format!("{prefix}<html lang='fr'><body><p>a\0b</p></body></html>");
        let (pages, meta, _) = analyze(data.as_bytes(), None).unwrap();
        assert_eq!(meta.languages, expected.into_iter().collect::<Vec<_>>());
        assert_eq!(
            read_html_properties(data.as_bytes(), None)
                .unwrap()
                .0
                .languages,
            meta.languages
        );
        assert_eq!(
            pages[0].last().unwrap()["content"][0]["content"],
            "a\u{fffd}b"
        );
        if prefix.starts_with('\0') {
            assert_eq!(pages[0][0]["content"][0]["content"], "\u{fffd}\u{fffd}");
        }
    }
}

/// 输入本来全空时接受空页，只有声明或字节序标记后没有文档时保持原解析错误。
#[test]
fn original_blank_bytes_and_missing_roots_are_distinct() {
    for data in [b"".as_slice(), b" \n", b"<html></html>"] {
        let (pages, _, _) = analyze(data, None).unwrap();
        assert!(pages[0].is_empty());
    }
    for data in [
        b"<!--x-->".as_slice(),
        b"<!doctype html>",
        b"\xef\xbb\xbf\n",
        b"\xff\xfe\x00\x00",
    ] {
        let e = analyze(data, None).unwrap_err();
        assert_eq!(e.format, Some(FormatException::HtmlParseError));
        assert_eq!(e.message, "Malformed HTML document: Document is empty");
    }
}

/// 核对不同字节序的标记处理，防止分词器再次丢弃解码后的正文。
#[test]
fn byte_order_mark_follows_transport_encoding() {
    for (data, text) in [
        (b"\xef\xbb\xbf".as_slice(), "ï»¿"),
        (b"\xff\xfe", "ÿþ"),
        (b"\xef\xbb\xbf\xef\xbb\xbfabc", "\u{feff}abc"),
        (b"\xff\xfe\xff\xfea\0", "\u{feff}a"),
        (b"\xff\xfe\0\0\xff\xfe\0\0a\0\0\0", "a"),
        (b"\0\0\xfe\xff\0\0\xfe\xff", "\u{feff}"),
    ] {
        let pages = HtmlModel.predict(data, None).unwrap();
        assert_eq!(pages[0][0]["content"][0]["content"], text);
    }
}
