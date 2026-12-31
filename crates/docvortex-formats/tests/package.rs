//! 构造可审阅的微型压缩包，核对预检发生在任何正文解析之前。
use docvortex_formats::{detection::*, package::Package};
use std::{
    io::{Cursor, Write},
    path::Path,
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

/// 只写入一个成员，方便分别修改声明和压缩流。
fn archive(name: &str, value: &str, stored: bool) -> Vec<u8> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(if stored {
        CompressionMethod::Stored
    } else {
        CompressionMethod::Deflated
    });
    zip.start_file(name, options).unwrap();
    zip.write_all(value.as_bytes()).unwrap();
    zip.finish().unwrap().into_inner()
}

/// 返回中央目录的记录偏移。
fn central(bytes: &[u8]) -> usize {
    bytes.windows(4).position(|s| s == b"PK\x01\x02").unwrap()
}

/// 多个嵌入 ZIP 之间互不影响，以完整结束记录确定目标目录。
#[test]
fn independent_embedded_archives() {
    let a = archive(
        "word/document.xml",
        r#"<document xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#,
        false,
    );
    let b = archive(
        "xl/workbook.xml",
        r#"<workbook xmlns="http://purl.oclc.org/ooxml/spreadsheetml/main"/>"#,
        false,
    );
    let bytes = [b"PREFIX".as_slice(), &a, &b, b"TRAILER"].concat();
    let package = Package::open(&bytes).unwrap();
    assert_eq!(package.count, 1);
    assert!(!package.contains("word/document.xml"));
    assert_eq!(guess_suffix_by_bytes(&bytes, None).unwrap(), "xlsx");
    assert_eq!(
        guess_suffix_by_bytes(&a, Some(Path::new("a.et"))).unwrap(),
        "unknown"
    );
    assert_eq!(guess_wps_suffix(&b, "et").unwrap(), "xlsx");
}

/// 伪造目录计数和长度必须在分配成员对象前被拒绝。
#[test]
fn dishonest_directory() {
    let mut bytes = archive("_rels/.rels", "ok", false);
    let e = bytes.len() - 22;
    bytes[e + 8..e + 12].copy_from_slice(&[2, 0, 2, 0]);
    assert!(
        Package::open(&bytes)
            .err()
            .unwrap()
            .message
            .contains("central-directory count")
    );
    bytes[e + 12..e + 16].copy_from_slice(&((32u32 << 20) + 1).to_le_bytes());
    assert_eq!(Package::open(&bytes).err().unwrap().code, "resource_limit");
}

/// 压缩、未压缩两种成员都测量实际输出，关系清单另受较小的预算约束。
#[test]
fn dishonest_payload() {
    for stored in [false, true] {
        let mut bytes = archive("_rels/.rels", "abcdef", stored);
        let c = central(&bytes);
        bytes[c + 24..c + 28].copy_from_slice(&2u32.to_le_bytes());
        let err = Package::open(&bytes).err().unwrap();
        assert_eq!(err.code, "open_failed");
        assert!(err.message.contains("size disagrees"));
        bytes[c + 24..c + 28].copy_from_slice(&((16u32 << 20) + 1).to_le_bytes());
        assert_eq!(Package::open(&bytes).err().unwrap().code, "resource_limit");
    }
}

/// 包内路径拒绝父目录与斜线逃逸，MIME 与 RTF 签名需要完整证据。
#[test]
fn publication_and_headers() {
    for path in ["../outside", "foo\\x", "/root"] {
        let bytes = archive(path, "data", false);
        for format in ["OFD", "EPUB"] {
            assert!(
                Package::open(&bytes)
                    .unwrap()
                    .validate_publication(format)
                    .is_err()
            );
        }
    }
    assert_eq!(rtf_header_offset(b"\xef\xbb\xbf\t {\\RTF1"), Some(5));
    assert_eq!(rtf_header_offset(b"{\\rtfX"), None);
    assert!(has_mhtml_header(
        b"Content-Type: multipart/related;\r\n boundary=\"x\"\r\n\r\n"
    ));
    assert!(!has_mhtml_header(
        b"Content-Type: multipart/related\r\n\r\n"
    ));
}

/// 对物理文件和内存源分别执行完整预检。文件指针在写完后停留在尾部。
fn disk(bytes: &[u8]) -> docvortex_schema::Result<Package<'static>> {
    let mut f = tempfile::tempfile().unwrap();
    f.write_all(bytes).unwrap();
    Package::open_ooxml_file(f)
}

/// 从多个窗口读取不可压缩数据和大型目录，交错读取文件末尾和头部的目标。
#[test]
fn streamed_metadata_members() {
    let mut state = 47u32;
    let payload: Vec<u8> = (0..440_000)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    writer.start_file("[Content_Types].xml", options).unwrap();
    writer.write_all(b"<Types/>").unwrap();
    writer
        .start_file("xl/media/file.bin", options.large_file(true))
        .unwrap();
    writer.write_all(&payload).unwrap();
    for i in 0..1300 {
        writer
            .start_file(format!("other-assets/file{i}.bin"), options)
            .unwrap();
        writer.write_all(b"payload").unwrap();
    }
    writer.start_file("xl/workbook.xml", options).unwrap();
    writer.write_all(b"<workbook/>").unwrap();
    let bytes = writer.finish().unwrap().into_inner();
    let src = [b"prefix".as_slice(), &bytes, b"trailer"].concat();
    for reader in [disk(&src).unwrap(), Package::open(&src).unwrap()] {
        assert_eq!(reader.count, 1303);
        assert_eq!(reader.xml("xl/workbook.xml", 200).unwrap(), "<workbook/>");
        assert_eq!(reader.xml("[Content_Types].xml", 200).unwrap(), "<Types/>");
        assert_eq!(reader.read("xl/media/file.bin", 500_000).unwrap(), payload);
        assert_eq!(
            reader.xml("other-assets/file130.bin", 40).unwrap(),
            "payload"
        );
    }
}

/// 目录伪造、超限以及真实解压量与声明不符时，物理文件不得绕过内存入口的保护。
#[test]
fn streamed_rejects_same_corruption() {
    for stored in [false, true] {
        let data = archive("_rels/.rels", &"x".repeat(260_000), stored);
        let central = central(&data);
        let end = data.len() - 22;
        for (at, value) in [
            (central + 24, 20),
            (central + 24, (16u32 << 20) + 1),
            (end + 8, 0x20002),
            (end + 12, 1 << 26),
        ] {
            let mut variant = data.clone();
            variant[at..at + 4].copy_from_slice(&value.to_le_bytes());
            let expected = Package::open(&variant).err().unwrap();
            assert_eq!(disk(&variant).err().unwrap(), expected);
        }
        for n in [1, 3, 17, 25, 64] {
            let truncated = &data[..data.len() - n];
            assert_eq!(
                disk(truncated).err().unwrap(),
                Package::open(truncated).err().unwrap()
            );
        }
    }
}
