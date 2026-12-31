//! 在第三方 ZIP 解析器分配成员表之前核对真实目录边界、成员数和 ZIP64 声明。
use super::{MAX_CENTRAL_DIRECTORY_BYTES, MAX_MEMBERS, failed};
use docvortex_schema::{DocumentError, Result};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    ops::Range,
};
/// 原版测试会临时下调目录大小，验证开关关闭后按产品常量执行。
fn directory_limit() -> usize {
    crate::limit(
        "ooxml_zip.MAX_CENTRAL_DIRECTORY_BYTES",
        MAX_CENTRAL_DIRECTORY_BYTES,
    )
}

/// 预检声明成员数和扫描真实目录时必须使用相同预算。
fn member_limit() -> usize {
    crate::limit("ooxml_zip.MAX_MEMBERS", MAX_MEMBERS)
}

const FOOTER: usize = 65535 + 22 + 20 + 56;
const EOCD: &[u8; 4] = b"PK\x05\x06";
const END64: &[u8; 4] = b"PK\x06\x06";

/// 保留与格式探测阶段一致的异常前缀。
fn malformed(reason: &str) -> DocumentError {
    failed(format!("Invalid ZIP directory: {reason}"))
}

/// 从已校验长度的固定记录中读取小端字段。
fn word(s: &[u8], offset: usize) -> u64 {
    u16::from_le_bytes(s[offset..offset + 2].try_into().unwrap()) as u64
}
/// 读取 ZIP 标准四字节字段并扩展为 64 位。
fn dword(s: &[u8], offset: usize) -> u64 {
    u32::from_le_bytes(s[offset..offset + 4].try_into().unwrap()) as u64
}
/// 读取 ZIP64 记录中的长度或偏移。
fn qword(s: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(s[offset..offset + 8].try_into().unwrap())
}

/// 验证 ZIP64 记录恰好在定位器之前结束，兼容带自解压前缀的相对偏移。
fn end64(data: &[u8], locator: usize, offset: u64) -> Result<(usize, &[u8])> {
    let check = |p: usize| -> Option<&[u8]> {
        let record = data.get(p..locator)?;
        if record.len() < 56 || !record.starts_with(END64) {
            return None;
        }
        (qword(record, 4) == (record.len() - 12) as u64).then_some(record)
    };
    for p in [usize::try_from(offset).ok(), locator.checked_sub(56)]
        .into_iter()
        .flatten()
    {
        if let Some(record) = check(p) {
            if record.len() - 12 > directory_limit() {
                return Err(DocumentError::limit(
                    "OOXML ZIP64 metadata exceeds the central-directory budget",
                    None,
                ));
            }
            return Ok((p, record));
        }
    }
    let start = locator.saturating_sub(directory_limit() + 12);
    for (index, window) in data[start..locator].windows(4).enumerate().rev() {
        if window == END64
            && let Some(record) = check(start + index)
        {
            return Ok((start + index, record));
        }
    }
    Err(malformed("Missing ZIP64 end record"))
}

pub(super) struct Directory {
    pub bytes: std::ops::Range<usize>,
    pub start: usize,
    pub count: usize,
}

/// 从尾部窗口计算原文件中的目录区间，字节视图和物理文件共用 ZIP64 及限额检查。
fn bounds(data: &[u8], base: usize) -> Result<Option<(Directory, Range<usize>)>> {
    let tail = data.len().saturating_sub(65535 + 22);
    let Some(index) = data[tail..].windows(4).rposition(|s| s == EOCD) else {
        return Ok(None);
    };
    let mut end = tail + index;
    let info = &data[end..];
    if info.len() < 22 {
        return Ok(None);
    }
    if info.len() < 22 + word(info, 20) as usize {
        return Err(malformed("Truncated ZIP comment"));
    }
    let zip_end = end + 22 + word(info, 20) as usize;
    if word(info, 4) != 0 || word(info, 6) != 0 {
        return Err(malformed("Multi-disk ZIP packages are not supported"));
    }
    let (mut disk_count, mut count, mut size, mut offset) = (
        word(info, 8),
        word(info, 10),
        dword(info, 12),
        dword(info, 16),
    );
    if end >= 20 && data[end - 20..end].starts_with(b"PK\x06\x07") {
        let locator = &data[end - 20..end];
        if dword(locator, 4) != 0 || dword(locator, 16) != 1 {
            return Err(malformed("Multi-disk ZIP64 packages are not supported"));
        }
        let (p, rec) = end64(
            data,
            end - 20,
            qword(locator, 8).saturating_sub(base as u64),
        )?;
        if dword(rec, 16) != 0 || dword(rec, 20) != 0 {
            return Err(malformed("Multi-disk ZIP64 packages are not supported"));
        }
        end = p;
        (disk_count, count, size, offset) = (
            qword(rec, 24),
            qword(rec, 32),
            qword(rec, 40),
            qword(rec, 48),
        );
    } else if size == u32::MAX as u64 || offset == u32::MAX as u64 {
        return Err(malformed("Missing ZIP64 locator"));
    }
    if count != disk_count {
        return Err(malformed("Inconsistent ZIP member counts"));
    }
    let max_dir = directory_limit();
    let max_members = member_limit();
    if size > max_dir as u64 {
        return Err(DocumentError::limit(
            format!("OOXML central directory exceeds {max_dir} bytes"),
            None,
        ));
    }
    let too_many =
        || DocumentError::limit(format!("OOXML package exceeds {max_members} members"), None);
    if count > max_members as u64 {
        return Err(too_many());
    }
    let end = base + end;
    let start = end
        .checked_sub(size as usize)
        .filter(|start| offset <= *start as u64)
        .ok_or_else(|| malformed("Invalid ZIP central-directory bounds"))?;
    Ok(Some((
        Directory {
            bytes: start - offset as usize..base + zip_end,
            start: offset as usize,
            count: count as usize,
        },
        start..end,
    )))
}

/// 逐项校验中央目录，伪造的计数不能影响 ZIP 库的分配。
fn check(data: &[u8], count: usize) -> Result<()> {
    let mut pos = 0;
    let end = data.len();
    let mut actual = 0;
    let max_members = member_limit();
    while pos < end {
        let header = data
            .get(pos..pos + 46)
            .ok_or_else(|| malformed("Truncated ZIP structure"))?;
        if !header.starts_with(b"PK\x01\x02") {
            return Err(malformed("Invalid central-directory record"));
        }
        pos += 46 + (word(header, 28) + word(header, 30) + word(header, 32)) as usize;
        if pos > end {
            return Err(malformed("Truncated central-directory record"));
        }
        actual += 1;
        if actual > max_members {
            return Err(DocumentError::limit(
                format!("OOXML package exceeds {max_members} members"),
                None,
            ));
        }
    }
    if actual != count {
        return Err(malformed("Inconsistent ZIP central-directory count"));
    }
    Ok(())
}

/// 从完整内存借用目录和有效 ZIP 范围，不额外复制正文。
pub(super) fn directory(data: &[u8]) -> Result<Option<Directory>> {
    let Some((entry, range)) = bounds(data, 0)? else {
        return Ok(None);
    };
    check(&data[range], entry.count)?;
    Ok(Some(entry))
}

/// 在物理源上只读取声明范围的目录，严格限制异常扩展尾记录的分配。
pub(super) fn file_directory(file: &mut File) -> Result<Option<Directory>> {
    let len = usize::try_from(file.metadata()?.len()).map_err(|_| failed("File is too large"))?;
    let mut start = len.saturating_sub(FOOTER);
    let mut tail = vec![0; len - start];
    file.seek(SeekFrom::Start(start as u64))?;
    for chunk in tail.chunks_mut(super::CHUNK) {
        file.read_exact(chunk)?;
    }
    let found = match bounds(&tail, start) {
        Err(e) if start > 0 && e.message == "Invalid ZIP directory: Missing ZIP64 end record" => {
            start = len.saturating_sub(FOOTER + directory_limit());
            tail.resize(len - start, 0);
            file.seek(SeekFrom::Start(start as u64))?;
            for chunk in tail.chunks_mut(super::CHUNK) {
                file.read_exact(chunk)?;
            }
            bounds(&tail, start)?
        }
        other => other?,
    };
    let Some((entry, range)) = found else {
        return Ok(None);
    };
    if range.start >= start {
        check(&tail[range.start - start..range.end - start], entry.count)?;
    } else {
        file.seek(SeekFrom::Start(range.start as u64))?;
        tail.resize(range.len(), 0);
        for chunk in tail.chunks_mut(super::CHUNK) {
            file.read_exact(chunk)?;
        }
        check(&tail, entry.count)?;
    }
    Ok(Some(entry))
}

/// 仅在 ZIP 库折叠重名记录时重新定位首个冲突，供 OFD 和 EPUB 报错。
pub(super) fn duplicate_name(data: &[u8], mut pos: usize, count: usize) -> Option<String> {
    let mut seen = std::collections::HashSet::new();
    for _ in 0..count {
        let header = data.get(pos..pos + 46)?;
        let len = word(header, 28) as usize;
        let name = data.get(pos + 46..pos + 46 + len)?;
        if !seen.insert(name) {
            return Some(String::from_utf8_lossy(name).into_owned());
        }
        pos += 46 + len + (word(header, 30) + word(header, 32)) as usize;
    }
    None
}
