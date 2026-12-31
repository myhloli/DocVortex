//! 直接验证归档公开接口，尤其是正文未引用时无法由文档输出观察的部分。
use super::*;
/// 最小相关消息，按原始字节保留各部件换行。
fn related(boundary: &str, headers: &str, parts: &[&str]) -> String {
    let mut result =
        format!("Content-Type: multipart/related; boundary={boundary}{headers}\r\n\r\n");
    for part in parts {
        result.push_str(&format!("--{boundary}\r\n{part}\r\n"))
    }
    result + &format!("--{boundary}--\r\n")
}
const BODY: &str = "Content-Type: text/html; charset=UTF-8\r\n\r\n<p>body</p>";
const ONE: &str = "Content-Type: image/png\r\nContent-ID: <one>\r\n\r\n1234";
const TWO: &str = "Content-Type: text/plain\r\nContent-Location: a%2eb.png?v=1\r\n\r\n5678";
#[test]
/// 同一资源按原始 URI 寻址，查询、百分号和哈希路由不能被错误折叠。
fn locations() {
    let raw = related(
        "x",
        "\r\nSnapshot-Content-Location: https://a.test/sub/",
        &[
            BODY,
            ONE,
            TWO,
            "Content-Location: https://frame.test/#/one\r\n\r\n1",
            "Content-Location: https://frame.test/#/two\r\n\r\n2",
        ],
    );
    let a = MhtmlArchive::new(raw.as_bytes(), None).unwrap();
    let p = a.find("a%2eb.png?v=1#fragment", None).unwrap();
    assert_eq!(p.source_uri(), "https://a.test/sub/a%2eb.png?v=1");
    assert_eq!(p.charset(), None);
    assert_eq!(a.root().charset(), Some("utf-8"));
    assert!(a.find("a.b.png?v=1", None).is_none());
    assert!(a.find("a%2eb.png?v=2", None).is_none());
    assert_eq!(a.find("CID:%6Fne", None).unwrap().media_type(), "image/png");
    assert_ne!(
        a.find("https://frame.test/#/one", None).unwrap().index,
        a.find("https://frame.test/#/two", None).unwrap().index
    );
}
#[test]
/// 私有子资源不会向上泄漏，外部共享资源仍可供嵌套正文使用。
fn scopes() {
    let child = related("y", "\r\nContent-ID: <child>", &[BODY, ONE]);
    let outer = related("x", "", &[BODY, &child]);
    let a = MhtmlArchive::new(outer.as_bytes(), None).unwrap();
    assert!(a.find("cid:one", None).is_none());
    let nested = related("z", "; start=\"<child>\"", &[&child, TWO]);
    let b = MhtmlArchive::new(nested.as_bytes(), None).unwrap();
    assert!(b.find("cid:one", None).is_some());
    assert!(b.find("a%2eb.png?v=1", None).is_some());
    assert!(b.decode(a.root()).is_err());
}
#[test]
/// 重复标识与未闭合边界在构造阶段失败，坏附件可以按需报告。
fn bad_resources() {
    for part in [ONE, TWO] {
        let raw = related("x", "", &[BODY, part, part]);
        assert!(
            MhtmlArchive::new(raw.as_bytes(), None)
                .err()
                .unwrap()
                .message
                .starts_with("Duplicate")
        );
    }
    let raw = related(
        "x",
        "",
        &[
            BODY,
            "Content-ID: <a>\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\n=<a>",
        ],
    );
    assert!(MhtmlArchive::new(raw.trim_end_matches("--x--\r\n").as_bytes(), None).is_err());
    let mut a = MhtmlArchive::new(raw.as_bytes(), None).unwrap();
    for _ in 0..2 {
        assert!(a.decode(a.find("cid:a", None).unwrap()).is_err());
        a.report("mhtml_resource_invalid", "cid:a");
    }
    assert_eq!(a.diagnostics().len(), 1)
}
#[cfg(feature = "validation")]
#[test]
/// 归档内相同部件复用解码结果，不同部件才再次扣减累计预算。
fn budget() {
    let raw = related("x", "", &[BODY, ONE, TWO]);
    let a = MhtmlArchive::new(raw.as_bytes(), None).unwrap();
    crate::validation::with_limits(
        [("document.mhtml.MAX_DECODED_BYTES".into(), a.html.len() + 4)].into(),
        || {
            let part = a.find("cid:one", None).unwrap();
            let bytes = a.decode(part).unwrap();
            assert_eq!(&*bytes, b"1234");
            assert!(Arc::ptr_eq(&bytes, &a.decode(part).unwrap()));
            assert_eq!(
                a.decode(a.find("a%2eb.png?v=1", None).unwrap())
                    .unwrap_err()
                    .format,
                Some(MhtmlResourceLimitError)
            );
        },
    )
}

/// 不丢弃 MIME 类型中的注释。外层控制判型，内层决定是否能选为正文。
#[test]
fn declared_media_types() {
    use crate::filetypes::has_mhtml_header;
    let raw = related("x", "", &[BODY]);
    assert!(has_mhtml_header(raw.as_bytes()));
    assert!(MhtmlArchive::new(raw.as_bytes(), None).is_ok());
    for media in ["multipart/related (note)", "(note) multipart/related"] {
        let data = raw.replacen("multipart/related", media, 1);
        assert!(!has_mhtml_header(data.as_bytes()));
        let err = MhtmlArchive::new(data.as_bytes(), None).err().unwrap();
        assert_eq!(err.message, "MHTML requires a multipart/related container");
    }
    let data = raw.replacen("text/html", "text/html (note)", 1);
    assert!(has_mhtml_header(data.as_bytes()));
    let err = MhtmlArchive::new(data.as_bytes(), None).err().unwrap();
    assert_eq!(
        err.message,
        "MHTML root does not contain a supported HTML document"
    );
}
