//! OLE2 存储树。读取、流名查找和嵌入预算只在单份文档内共享。
use super::*;
use cfb::CompoundFile;
use docvortex_common::{assets::folded_path, unicode::repr};
use docvortex_schema::FormatException::*;
use std::{
    collections::BTreeMap,
    io::{Cursor, Read},
};

pub const MAX_ENTRY_BYTES: usize = 128 << 20;
pub const MAX_TOTAL_BYTES: usize = 512 << 20;
pub const MAX_GRID_SLOTS: usize = 4_000_000;
pub const MAX_RECORD_DEPTH: usize = 64;
pub const MAX_RECORDS: usize = 16_000_000;
pub const MAX_PICTURES: usize = 100_000;

/// 旧式二进制容器、记录和 RTF 共用的损坏输入错误。
pub fn malformed(message: impl Into<String>) -> DocumentError {
    DocumentError::format(LegacyOfficeMalformedError, message)
}
/// 精确区分超限与可忽略的单张图片损坏。
pub fn over(message: impl Into<String>) -> DocumentError {
    DocumentError::format(LegacyOfficeResourceLimitError, message)
}
/// 受密码保护的文件沿原版错误路径退出。
pub fn encrypted(message: impl Into<String>) -> DocumentError {
    DocumentError::format(LegacyOfficeEncryptedError, message)
}
pub struct Ole<'a> {
    file: CompoundFile<Cursor<&'a [u8]>>,
    streams: BTreeMap<String, (String, u64)>,
    total: usize,
}
impl<'a> Ole<'a> {
    /// 只建立目录索引，内容需要时才读入。
    pub fn open(data: &'a [u8]) -> Result<Self> {
        if data.len() > MAX_TOTAL_BYTES {
            return Err(over(format!(
                "input exceeds max_total_bytes={MAX_TOTAL_BYTES}"
            )));
        }
        if !data.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
            return Err(malformed(
                "not a readable OLE2 compound file: not an OLE2 structured storage file",
            ));
        }
        let file = CompoundFile::open(Cursor::new(data))
            .map_err(|e| malformed(format!("not a readable OLE2 compound file: {e}")))?;
        let mut streams = BTreeMap::new();
        for item in file.walk().filter(cfb::Entry::is_stream) {
            let name = item
                .path()
                .to_string_lossy()
                .trim_start_matches('/')
                .to_owned();
            streams.insert(folded_path(&name), (name, item.len()));
        }
        Ok(Self {
            file,
            streams,
            total: 0,
        })
    }
    /// 根据完整路径忽略大小写查找流。
    pub fn contains(&self, name: &str) -> bool {
        self.streams.contains_key(&folded_path(name))
    }
    /// 按折叠键排序遍历指定存储下的全部原始流名。
    pub fn names(&self, prefix: &str) -> impl Iterator<Item = &str> {
        let prefix = folded_path(prefix);
        self.streams
            .iter()
            .filter(move |(k, _)| k.starts_with(&prefix))
            .map(|(_, v)| v.0.as_str())
    }
    /// 不存在的可选流按空流读取，损坏或超限仍返回错误。
    pub fn optional(&mut self, name: &str) -> Result<Vec<u8>> {
        if self.contains(name) {
            self.read(name)
        } else {
            Ok(vec![])
        }
    }
    /// 对声明长度及解压读取结果同时计费，整个文档的累计预算不能通过重复打开同一流绕过。
    pub fn read(&mut self, name: &str) -> Result<Vec<u8>> {
        let Some((actual, size)) = self.streams.get(&folded_path(name)) else {
            return Err(DocumentError::format(
                LegacyOfficeMissingPartError,
                format!("missing required OLE stream: {name}"),
            ));
        };
        let large = || {
            over(format!(
                "stream {} exceeds max_entry_bytes={MAX_ENTRY_BYTES}",
                repr(name)
            ))
        };
        if *size > MAX_ENTRY_BYTES as u64 {
            return Err(large());
        }
        if self.total + *size as usize > MAX_TOTAL_BYTES {
            return Err(over(format!(
                "OLE streams exceed max_total_bytes={MAX_TOTAL_BYTES}"
            )));
        }
        let mut bytes = Vec::with_capacity((*size as usize).min(1 << 16));
        self.file
            .open_stream(actual)
            .and_then(|f| f.take(MAX_ENTRY_BYTES as u64 + 1).read_to_end(&mut bytes))
            .map_err(|e| malformed(format!("cannot read OLE stream {}: {e}", repr(name))))?;
        if bytes.len() > MAX_ENTRY_BYTES {
            return Err(large());
        }
        self.total += bytes.len();
        Ok(bytes)
    }
}
