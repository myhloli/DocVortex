//! 文档包支持内存与文件两种来源，按规范成员名读取，共用目录预检和实际解压预算。
mod directory;
mod stream;
use docvortex_common::unicode::repr;
use docvortex_schema::{DocumentError, Result};
use flate2::{Decompress, FlushDecompress, Status};
use indexmap::IndexMap;
use std::{
    fs::File,
    io::{BufRead, BufReader, Cursor, Read, Seek, SeekFrom},
};
use stream::Source;
use zip::{CompressionMethod, ZipArchive};

pub const MAX_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 4096 * 1024 * 1024;
pub const MAX_MEMBERS: usize = 1_000_000;
pub const MAX_CENTRAL_DIRECTORY_BYTES: usize = 32 * 1024 * 1024;
pub const MAX_CONTROL_XML_BYTES: u64 = 16 * 1024 * 1024;
const CHUNK: usize = 64 * 1024;
const OOXML_MARKERS: [&str; 5] = [
    "[Content_Types].xml",
    "_rels/.rels",
    "word/document.xml",
    "xl/workbook.xml",
    "ppt/presentation.xml",
];

/// 包结构无效属于文档打开错误，不得与预算错误混淆。
pub fn failed(message: impl Into<String>) -> DocumentError {
    DocumentError::new("open_failed", message, None)
}

#[derive(Debug, Clone)]
pub struct Member {
    pub size: u64,
    pub compressed_size: u64,
    pub compression: CompressionMethod,
    pub encrypted: bool,
    pub crc32: u32,
    start: u64,
}

impl Member {
    /// 只允许已完整验证的 Store 和 Deflate 方法。
    pub fn supported(&self) -> bool {
        matches!(
            self.compression,
            CompressionMethod::Stored | CompressionMethod::Deflated
        )
    }
}

pub struct Package<'a> {
    data: Option<&'a [u8]>,
    archive: ZipArchive<Source<'a>>,
    pub entries: IndexMap<String, Member>,
    pub count: usize,
    pub duplicate: Option<String>,
    pub is_ooxml: bool,
    directory: usize,
}

/// 控制 XML 使用单独上限，避免小型关系表消耗完整正文预算。
fn member_limit(name: &str) -> u64 {
    let maximum = crate::limit("ooxml_zip.MAX_ENTRY_BYTES", MAX_ENTRY_BYTES as usize) as u64;
    if name == "[Content_Types].xml" || name.ends_with(".rels") {
        (crate::limit(
            "ooxml_zip.MAX_CONTROL_XML_BYTES",
            MAX_CONTROL_XML_BYTES as usize,
        ) as u64)
            .min(maximum)
    } else {
        maximum
    }
}
/// 压缩量允许编码开销，仍须限制实际读取量。
fn compressed_limit(n: u64) -> u64 {
    n + n / 100 + CHUNK as u64
}

impl<'a> Package<'a> {
    /// 先验证中央目录，未发现 ZIP 身份时允许其它检测器继续。
    pub fn probe(data: &'a [u8]) -> Result<Option<Self>> {
        let Some(directory::Directory {
            bytes,
            start: directory,
            count,
        }) = directory::directory(data)?
        else {
            return Ok(None);
        };
        // 嵌入式文档可包含多个完整 ZIP，只向读取器提交本次预检定位的归档。
        let data = &data[bytes];
        let Ok(archive) = ZipArchive::new(Source::Bytes(Cursor::new(data))) else {
            return Ok(None);
        };
        Self::index(archive, Some(data), directory, count).map(Some)
    }

    /// 路径判型复用文档包读取器。无归档标记时返回空，目录或解压预算错误继续上报。
    pub(crate) fn probe_file(mut file: File) -> Result<Option<Self>> {
        let Some(dir) = directory::file_directory(&mut file)? else {
            return Ok(None);
        };
        let stream = Source::file(file, dir.bytes);
        let Ok(archive) = ZipArchive::new(stream) else {
            return Ok(None);
        };
        Self::index(archive, None, dir.start, dir.count).map(Some)
    }

    /// 显式读取 OOXML 元数据时，即使缺少格式标记，也须校验每个成员。
    pub fn open_ooxml_file(file: File) -> Result<Self> {
        let package = Self::probe_file(file)?.ok_or_else(|| failed("File is not a zip file"))?;
        if !package.is_ooxml {
            package.validate_ooxml()?;
        }
        Ok(package)
    }

    /// 对文件和内存来源执行相同的声明预检，再检查实际解压量。
    fn index(
        mut archive: ZipArchive<Source<'a>>,
        data: Option<&'a [u8]>,
        directory: usize,
        count: usize,
    ) -> Result<Self> {
        let is_ooxml = OOXML_MARKERS
            .iter()
            .any(|name| archive.index_for_name(name).is_some());
        let mut entries = IndexMap::with_capacity(archive.len());
        for i in 0..archive.len() {
            // 损坏的可选成员保留原版容错，在实际要求读取的入口报告缺失。
            let Ok(file) = archive.by_index_raw(i) else {
                continue;
            };
            entries.insert(
                file.name().to_owned(),
                Member {
                    size: file.size(),
                    compressed_size: file.compressed_size(),
                    compression: file.compression(),
                    encrypted: file.encrypted(),
                    crc32: file.crc32(),
                    start: file.data_start(),
                },
            );
        }
        let duplicate = if archive.len() != count {
            if let Some(bytes) = data {
                directory::duplicate_name(bytes, directory, count)
            } else {
                // ZIP 库折叠重名时才回读原始记录。仅取已验证目录，不碰成员载荷。
                let mut source = archive.clone().into_inner();
                source.seek(SeekFrom::Start(directory as u64))?;
                let mut raw = Vec::new();
                source
                    .take(MAX_CENTRAL_DIRECTORY_BYTES as u64)
                    .read_to_end(&mut raw)?;
                directory::duplicate_name(&raw, 0, count)
            }
        } else {
            None
        };
        let package = Self {
            data,
            archive,
            entries,
            count,
            duplicate,
            is_ooxml,
            directory,
        };
        if package.is_ooxml {
            package.validate_ooxml()?;
        }
        Ok(package)
    }

    /// 明确指定格式时要求存在合法 ZIP 包。
    pub fn open(data: &'a [u8]) -> Result<Self> {
        Self::probe(data)?.ok_or_else(|| failed("File is not a zip file"))
    }

    /// 判断包内成员，不做平台路径或大小写转换。
    pub fn contains(&self, name: &str) -> bool {
        self.entries.contains_key(name)
    }

    /// 按需解压，限制声明大小、实际输出和 CRC，不将原包解到宿主目录。
    pub fn read(&self, name: &str, limit: u64) -> Result<Vec<u8>> {
        let item = self
            .entries
            .get(name)
            .ok_or_else(|| failed(format!("Missing ZIP member: {name}")))?;
        if item.size > limit {
            return Err(DocumentError::limit(
                format!("ZIP member {name:?} exceeds {limit} bytes"),
                None,
            ));
        }
        let mut archive = self.archive.clone();
        let mut file = archive
            .by_name(name)
            .map_err(|e| failed(e.to_string()))?
            .take(item.size.saturating_add(1));
        let mut data = Vec::with_capacity(item.size.min(CHUNK as u64) as usize);
        file.read_to_end(&mut data)
            .map_err(|e| failed(e.to_string()))?;
        if data.len() as u64 > item.size {
            return Err(DocumentError::limit(
                "ZIP member exceeds the declared size",
                None,
            ));
        }
        if data.len() as u64 != item.size {
            return Err(failed("Truncated ZIP member"));
        }
        Ok(data)
    }

    /// 探测非必需部件，损坏的属性不会遮蔽正文。
    pub fn optional(&self, name: &str, limit: u64) -> Option<Vec<u8>> {
        self.read(name, limit).ok()
    }

    /// 声明预算通过后再检查实际展开量，防止借伪造的长度绕过整体限制。
    pub fn validate_ooxml(&self) -> Result<()> {
        if self.count != self.archive.len() {
            return Err(failed("Duplicate OOXML ZIP member names"));
        }
        let max_total = MAX_TOTAL_BYTES;
        #[cfg(feature = "validation")]
        let max_total = crate::limit("ooxml_zip.MAX_TOTAL_BYTES", max_total as usize) as u64;
        let (mut total, mut compressed) = (0u64, 0u64);
        for (name, m) in &self.entries {
            let limit = member_limit(name);
            if m.size > limit {
                return Err(DocumentError::limit(
                    format!("OOXML member {} exceeds {limit} bytes", repr(name)),
                    None,
                ));
            }
            if m.compressed_size > compressed_limit(limit) {
                return Err(DocumentError::limit(
                    format!(
                        "OOXML compressed member {} exceeds the input budget",
                        repr(name)
                    ),
                    None,
                ));
            }
            total += m.size;
            compressed += m.compressed_size;
            if total > max_total {
                return Err(DocumentError::limit(
                    format!("OOXML expanded package exceeds {max_total} bytes"),
                    None,
                ));
            }
            if compressed > compressed_limit(max_total) {
                return Err(DocumentError::limit(
                    "OOXML compressed package exceeds the input budget",
                    None,
                ));
            }
            if !m.supported() {
                return Err(failed(
                    "OOXML ZIP supports only Stored and Deflate compression",
                ));
            }
        }
        let mut actual = 0;
        let mut buffer = vec![0u8; CHUNK];
        for (name, m) in &self.entries {
            actual += self.scan(
                name,
                m,
                (max_total - actual).min(member_limit(name)),
                &mut buffer,
            )?;
        }
        Ok(())
    }

    /// 对原始 Deflate 流独立计数，截断的可选内容在消费时处理，额外尾部数据明确拒绝。
    fn scan(&self, name: &str, m: &Member, limit: u64, output: &mut [u8]) -> Result<u64> {
        if m.encrypted {
            return Ok(0);
        }
        let Some(end) = m
            .start
            .checked_add(m.compressed_size)
            .filter(|&end| end <= self.directory as u64)
        else {
            return Ok(0);
        };
        let overflow = || {
            DocumentError::limit(
                format!(
                    "OOXML actual decompression exceeds the budget at {}",
                    repr(name)
                ),
                None,
            )
        };
        let actual = if m.compression == CompressionMethod::Stored {
            m.compressed_size
        } else if let Some(data) = self.data {
            let mut compressed = &data[m.start as usize..end as usize];
            scan_deflate(&mut compressed, name, m.compressed_size, limit, output)?
        } else {
            let mut source = self.archive.clone().into_inner();
            source.seek(SeekFrom::Start(m.start))?;
            let mut compressed = BufReader::with_capacity(CHUNK, source.take(m.compressed_size));
            scan_deflate(&mut compressed, name, m.compressed_size, limit, output)?
        };
        if actual > limit {
            return Err(overflow());
        }
        if actual != m.size {
            return Err(failed(format!(
                "OOXML member size disagrees with decompressed data: {name}"
            )));
        }
        Ok(actual)
    }
}

/// 在固定缓冲内扫描裸 Deflate 数据。对异常尾部、跨块输出和伪造的展开长度执行相同检查。
fn scan_deflate(
    input: &mut impl BufRead,
    name: &str,
    declared: u64,
    limit: u64,
    output: &mut [u8],
) -> Result<u64> {
    let mut dec = Decompress::new(false);
    loop {
        let (old_in, old_out) = (dec.total_in(), dec.total_out());
        let size = (limit - old_out + 1).min(output.len() as u64) as usize;
        let bytes = input.fill_buf()?;
        let result = dec.decompress(bytes, &mut output[..size], FlushDecompress::None);
        input.consume((dec.total_in() - old_in) as usize);
        if dec.total_out() > limit {
            return Err(DocumentError::limit(
                format!(
                    "OOXML actual decompression exceeds the budget at {}",
                    repr(name)
                ),
                None,
            ));
        }
        if matches!(result, Ok(Status::StreamEnd)) {
            if dec.total_in() != declared {
                return Err(failed(format!(
                    "Unexpected data after OOXML Deflate stream: {name}"
                )));
            }
            return Ok(dec.total_out());
        }
        if result.is_err() || (dec.total_in(), dec.total_out()) == (old_in, old_out) {
            return Ok(dec.total_out());
        }
    }
}

pub const PUBLICATION_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
pub const PUBLICATION_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
pub const PUBLICATION_ENTRIES: usize = 100_000;

impl Package<'_> {
    /// 验证 EPUB 和 OFD 共用的包内路径、加密、压缩和目录限额。
    pub fn validate_publication(&self, format: &str) -> Result<()> {
        self.validate_publication_limits(
            format,
            PUBLICATION_ENTRIES,
            PUBLICATION_ENTRY_BYTES,
            PUBLICATION_TOTAL_BYTES,
        )
    }
    /// 按出版物类型给出的条目、成员和全书预算检查中央目录。
    pub(crate) fn validate_publication_limits(
        &self,
        format: &str,
        entries: usize,
        entry_bytes: u64,
        total_bytes: u64,
    ) -> Result<()> {
        let limit = |text: String| {
            DocumentError::limit(format!("{format} resource limit exceeded: {text}"), None)
        };
        let invalid = |msg: String| failed(format!("Malformed {format} package: {msg}"));
        if self.count > entries {
            return Err(limit(format!("max_entry_count={entries}")));
        }
        if let Some(name) = self.duplicate.as_deref() {
            return Err(invalid(format!("duplicate member '{name}'")));
        }
        let mut size = 0;
        for (name, m) in &self.entries {
            if name.contains(['\0', '\\'])
                || name.starts_with('/')
                || name.split('/').any(|part| part == "..")
                || name.split('/').all(|part| matches!(part, "" | "."))
            {
                return Err(invalid(format!("unsafe member path '{name}'")));
            }
            if m.encrypted {
                return Err(DocumentError::new(
                    "file_encrypted",
                    format!("Encrypted {format} ZIP member is not supported: '{name}'"),
                    None,
                ));
            }
            if !m.supported() {
                return Err(invalid(format!("unsupported ZIP compression for '{name}'")));
            }
            if m.size > entry_bytes {
                return Err(limit(format!(
                    "member '{name}' exceeds max_entry_bytes={entry_bytes}"
                )));
            }
            size += m.size;
            if size > total_bytes {
                return Err(limit(format!("max_total_bytes={total_bytes}")));
            }
        }
        Ok(())
    }
    /// 将包内 XML 严格解码为自有文本，供各领域解析器按作用域借用。
    pub fn xml(&self, name: &str, limit: u64) -> Result<String> {
        let data = self.read(name, limit)?;
        Ok(docvortex_common::assets::xml_text(&data)?.into_owned())
    }
}

#[cfg(feature = "validation")]
#[doc(hidden)]
/// 只在验收中独立回放原版目录预检。无需为伪目录构造本地文件内容。
pub fn checked_member_count(data: &[u8]) -> Result<usize> {
    directory::directory(data)?
        .map(|entry| entry.count)
        .ok_or_else(|| failed("File is not a zip file"))
}

#[cfg(feature = "validation")]
#[doc(hidden)]
/// 在缩小预算的验收线程中直接使用与路径判型相同的按需读取入口。
pub fn inspected_file(file: File) -> Result<Package<'static>> {
    Package::probe_file(file)?.ok_or_else(|| failed("File is not a zip file"))
}
