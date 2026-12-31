//! 直接构造包和计算结果，不需要 Python、Office 或原始仓库。
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};
/// 在内存中写入指定的测试部件，不依赖 ZIP 时间戳。
pub(crate) fn package(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut archive = ZipWriter::new(Cursor::new(vec![]));
    for (path, text) in parts {
        archive
            .start_file(*path, SimpleFileOptions::default())
            .unwrap();
        archive.write_all(text.as_bytes()).unwrap();
    }
    archive.finish().unwrap().into_inner()
}
