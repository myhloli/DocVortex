//! 直接覆盖不经过 SDK 正文输出的容器限制及 XML 恢复边界。
use super::*;
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};
/// 构造缺少 mimetype 的小型合法书脊，便于单独改变每项限制。
fn sample(extra: &[(&str, &str)]) -> Vec<u8> {
    let files = [
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
        ),
        (
            "book.opf",
            r#"<package><manifest><item id="p" href="OPS/p.xhtml" media-type="application/xhtml+xml"/><item id="c" href="bad" fallback="c"/></manifest><spine><itemref idref="c"/><itemref idref="p" linear="no"/></spine></package>"#,
        ),
        (
            "OPS/p.xhtml",
            "<!DOCTYPE html><html><body><p>chapter<br>tail</p></body></html>",
        ),
    ];
    let mut w = ZipWriter::new(Cursor::new(vec![]));
    for (path, text) in files.iter().chain(extra) {
        w.start_file(*path, SimpleFileOptions::default()).unwrap();
        w.write_all(text.as_bytes()).unwrap()
    }
    w.finish().unwrap().into_inner()
}
#[test]
/// 拒绝实体和控制文件的 DTD，只容许没有实体的外部 XHTML 类型声明。
fn document_types() {
    for src in [
        r#"<!DOCTYPE html [<!ENTITY local "hi">]><html><body>&local;</body></html>"#,
        r#"<!DOCTYPE html [<!ENTITY local "hi">]><html><body><br></body></html>"#,
    ] {
        assert!(
            xml::chapter(src.as_bytes(), "p.xhtml", false)
                .err()
                .unwrap()
                .message
                .contains("DTD")
        );
    }
    assert!(
        xml::strict("<!DOCTYPE html><html/>", "content.opf")
            .err()
            .unwrap()
            .message
            .contains("DTD")
    );
    assert!(
        xml::chapter(
            b"<!DOCTYPE html SYSTEM 'https://invalid/unknown'><html/>",
            "p",
            false
        )
        .unwrap()
        .is_some()
    )
}
#[test]
/// 失效回退项占空页，不允许伪装的路径分隔符切换到其他目录。
fn targets() {
    let bytes = sample(&[("a/b", "x")]);
    let book = Book::open(&bytes).unwrap();
    assert_eq!(
        book.target("../a/b#%32", "OPS/p.xhtml"),
        Some(("a/b".to_owned(), Some("2".into())))
    );
    for path in [
        "%2e%2e/a/b",
        "../a%2fb",
        "../../a/b",
        "../a%5Cb",
        "https://x/a/b",
    ] {
        assert!(book.target(path, "OPS/p.xhtml").is_none())
    }
    let pages = EpubModel.predict(&bytes).unwrap();
    assert_eq!(pages.len(), 2);
    assert!(pages[0].is_empty());
    assert_eq!(pages[1][0]["content"][0]["content"], "chapter\ntail");
    assert!(
        EpubModel
            .predict(&sample(&[("../escape", "x")]))
            .unwrap_err()
            .message
            .contains("unsafe member path")
    );
}
#[test]
/// 只读属性不会解开加密章节，正文读取时按专有类型报错。
fn encrypted_body() {
    let data = sample(&[(
        "META-INF/encryption.xml",
        r#"<wrapper><CipherReference URI="OPS/p.xhtml"/></wrapper>"#,
    )]);
    assert_eq!(read_epub_properties(&data).unwrap().0.page_count, Some(2));
    assert_eq!(
        EpubModel.predict(&data).unwrap_err().format,
        Some(EpubEncryptedError)
    );
}
#[cfg(feature = "validation")]
#[test]
/// 缩小测试预算重现成员、节点、深度与累计图片超限，缓存命中不重复收费。
fn limits() {
    let data = sample(&[("a", "1234"), ("b", "5678")]);
    for (key, value) in [
        ("MAX_ENTRY_BYTES", 32),
        ("MAX_TOTAL_BYTES", 20),
        ("MAX_ENTRY_COUNT", 2),
        ("MAX_XML_NODES", 2),
        ("MAX_XML_DEPTH", 2),
    ] {
        crate::validation::with_limits([(format!("epub.package.{key}"), value)].into(), || {
            let error = EpubModel.predict(&data).unwrap_err();
            assert_eq!(error.format, Some(EpubResourceLimitError));
            assert!(error.message.contains(&key.to_lowercase()));
        })
    }
    crate::validation::with_limits(
        [("epub.package.MAX_ASSET_TOTAL_BYTES".into(), 4)].into(),
        || {
            let mut b = Book::open(&data).unwrap();
            assert!(b.read("a", true).is_ok());
            assert!(b.read("a", true).is_ok());
            assert_eq!(
                b.read("b", true).unwrap_err().format,
                Some(EpubResourceLimitError)
            );
        },
    )
}

/// 只有 XML 解析得到的命名空间属性能补充 id。HTML 和容错解析均保留普通文字。
#[test]
fn xml_id_respects_the_actual_parser() {
    let source = r#"<html><body><h1 xml:id="destination">Title</h1>
        <h2 id=" " xml:id="space">A</h2><h3 id="" xml:id="empty">B</h3>
        <h4 id=" first " xml:id="second">C</h4></body></html>"#;
    let damaged = source.replace("</body>", "<p>tail<br></body>");
    let valid = xml::chapter(source.as_bytes(), "valid.xhtml", false)
        .unwrap()
        .unwrap();
    let recovered = xml::chapter(damaged.as_bytes(), "damaged.xhtml", false)
        .unwrap()
        .unwrap();
    let html = Markup::parse_document(source);
    for (tree, expected) in [
        (
            &valid,
            [Some("destination"), None, Some("empty"), Some("first")],
        ),
        (&recovered, [None, None, None, Some("first")]),
        (&html, [None, None, None, Some("first")]),
    ] {
        let actual =
            ["h1", "h2", "h3", "h4"].map(|tag| element_id(&tree[tree.find(ROOT, tag).unwrap()]));
        assert_eq!(actual, expected);
    }
}
