//! 宿主文档编码的严格解码语义，与 HTML 浏览器容错解码分开。
use crate::gb_overrides::GB_OVERRIDES;
use docvortex_schema::{DocumentError, Result, invalid};
use encoding_rs::{GB18030, WINDOWS_1252};
use std::borrow::Cow;

/// 在字符边界应用旧版 GB18030 的映射差异，普通片段由标准解码库直接处理。
pub fn decode_gb18030(bytes: &[u8]) -> Option<Cow<'_, str>> {
    let mut i = 0;
    let mut start = 0;
    let mut out = String::new();
    while i < bytes.len() {
        let lead = bytes[i];
        if lead < 0x80 {
            i += 1;
            continue;
        }
        if lead == 0x80 || lead == 0xff {
            return None;
        }
        let end = i + if bytes.get(i + 1)?.is_ascii_digit() {
            4
        } else {
            2
        };
        let unit = bytes.get(i..end)?;
        if matches!(lead, 0x81 | 0xa3 | 0xa6 | 0xa8 | 0xfe)
            && let Ok(k) = GB_OVERRIDES.binary_search_by_key(&unit, |v| v.0)
        {
            out.push_str(
                &GB18030.decode_without_bom_handling_and_without_replacement(&bytes[start..i])?,
            );
            out.push(GB_OVERRIDES[k].1);
            start = end;
        }
        i = end;
    }
    let tail = GB18030.decode_without_bom_handling_and_without_replacement(&bytes[start..])?;
    if start == 0 {
        return Some(tail);
    }
    out.push_str(&tail);
    Some(Cow::Owned(out))
}

/// Windows-1252 的五个未定义字节不作为控制字符接受。
pub fn decode_windows_1252(bytes: &[u8]) -> Option<Cow<'_, str>> {
    if bytes
        .iter()
        .any(|b| matches!(*b, 0x81 | 0x8d | 0x8f | 0x90 | 0x9d))
    {
        return None;
    }
    WINDOWS_1252.decode_without_bom_handling_and_without_replacement(bytes)
}

/// 错误定位使用字节偏移，单字节错误保留原始值。
fn codec_error(codec: &str, bytes: &[u8], start: usize, end: usize, reason: &str) -> DocumentError {
    let location = if end == start + 1 {
        format!("byte 0x{:02x} in position {start}", bytes[start])
    } else {
        format!("bytes in position {start}-{}", end - 1)
    };
    invalid(format!("'{codec}' codec can't decode {location}: {reason}"))
}

/// 严格解码 UTF-8，带签名的文档由调用方先移除签名。
pub fn strict_utf8(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|e| {
        let start = e.valid_up_to();
        let (end, reason) = match e.error_len() {
            None => (bytes.len(), "unexpected end of data"),
            Some(len) if (0xc2..=0xf4).contains(&bytes[start]) => {
                (start + len, "invalid continuation byte")
            }
            Some(len) => (start + len, "invalid start byte"),
        };
        codec_error("utf-8", bytes, start, end, reason)
    })
}

/// 读取含 BOM 的 UTF-16。遇到孤立代理项或截断数据时报告原文件位置。
pub fn strict_utf16(bytes: &[u8]) -> Result<String> {
    let (name, read) = match bytes.get(..2) {
        Some([0xff, 0xfe]) => ("utf-16-le", u16::from_le_bytes as fn([u8; 2]) -> u16),
        Some([0xfe, 0xff]) => ("utf-16-be", u16::from_be_bytes as fn([u8; 2]) -> u16),
        _ => return Err(invalid("UTF-16 stream does not start with BOM")),
    };
    let mut out = String::with_capacity(bytes.len() / 2);
    let mut offset = 2;
    let mut units = bytes[2..].as_chunks::<2>().0.iter().copied().map(read);
    while let Some(unit) = units.next() {
        let (scalar, len) = match unit {
            0xd800..=0xdbff => {
                let Some(next) = units.next() else {
                    return Err(codec_error(
                        name,
                        bytes,
                        offset,
                        bytes.len(),
                        "unexpected end of data",
                    ));
                };
                if !(0xdc00..=0xdfff).contains(&next) {
                    return Err(codec_error(
                        name,
                        bytes,
                        offset,
                        offset + 2,
                        "illegal UTF-16 surrogate",
                    ));
                }
                (
                    0x10000 + ((unit as u32 - 0xd800) << 10) + (next as u32 - 0xdc00),
                    4,
                )
            }
            0xdc00..=0xdfff => {
                return Err(codec_error(
                    name,
                    bytes,
                    offset,
                    offset + 2,
                    "illegal encoding",
                ));
            }
            _ => (unit as u32, 2),
        };
        out.push(char::from_u32(scalar).expect("validated UTF-16"));
        offset += len;
    }
    if offset != bytes.len() {
        return Err(codec_error(
            name,
            bytes,
            offset,
            bytes.len(),
            "truncated data",
        ));
    }
    Ok(out)
}
