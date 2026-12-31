//! Office 记录共用的有界小端读取。遇到截断由各记录类型决定跳过还是报告格式错误。
use std::borrow::Cow;

/// 给定偏移读取完整小端字段，避免未对齐访问及超出输入范围。
pub trait Bytes {
    /// 仅在偏移和长度都可满足时返回完整窗口。
    fn window(&self, offset: usize, len: usize) -> Option<&[u8]>;
    /// 读取固定位宽的原始字节数组。
    fn fixed<const N: usize>(&self, offset: usize) -> Option<[u8; N]> {
        self.window(offset, N)?.try_into().ok()
    }
    /// 读取无符号双字节。
    fn le16(&self, offset: usize) -> Option<u16> {
        Some(u16::from_le_bytes(self.fixed(offset)?))
    }
    /// 读取有符号双字节。
    fn i16_le(&self, offset: usize) -> Option<i16> {
        Some(i16::from_le_bytes(self.fixed(offset)?))
    }
    /// 读取无符号四字节。
    fn le32(&self, offset: usize) -> Option<u32> {
        Some(u32::from_le_bytes(self.fixed(offset)?))
    }
    /// 读取有符号四字节。
    fn i32_le(&self, offset: usize) -> Option<i32> {
        Some(i32::from_le_bytes(self.fixed(offset)?))
    }
    /// 读取无符号八字节。
    fn le64(&self, offset: usize) -> Option<u64> {
        Some(u64::from_le_bytes(self.fixed(offset)?))
    }
    /// 读取 IEEE 754 双精度数。
    fn f64_le(&self, offset: usize) -> Option<f64> {
        Some(f64::from_le_bytes(self.fixed(offset)?))
    }
}
impl Bytes for [u8] {
    /// 不接受整数溢出的窗口边界。
    fn window(&self, offset: usize, len: usize) -> Option<&[u8]> {
        self.get(offset..offset.checked_add(len)?)
    }
}
/// 以替换字符处理非配对代理项，流末的单个字节不和下一条记录拼接。
pub fn utf16le(data: &[u8]) -> String {
    char::decode_utf16(
        data.as_chunks::<2>()
            .0
            .iter()
            .map(|v| u16::from_le_bytes([v[0], v[1]])),
    )
    .map(|v| v.unwrap_or(char::REPLACEMENT_CHARACTER))
    .collect()
}
/// 解码带 Windows 代码页的传统文本，不按网页规则删除开头的 BOM。
pub fn decode(data: &[u8], codepage: u16) -> Cow<'_, str> {
    use encoding_rs::*;
    let codec = match codepage {
        0 | 1252 => WINDOWS_1252,
        65001 => UTF_8,
        1200 => UTF_16LE,
        1201 => UTF_16BE,
        936 => GBK,
        54936 => GB18030,
        932 => SHIFT_JIS,
        949 => EUC_KR,
        950 => BIG5,
        10000 => MACINTOSH,
        874 => WINDOWS_874,
        866 => IBM866,
        n => Encoding::for_label(format!("windows-{n}").as_bytes()).unwrap_or(WINDOWS_1252),
    };
    codec.decode_without_bom_handling(data).0
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 确保极大偏移、截断字段和不完整代理项都不越界。
    #[test]
    fn windows() {
        let b = [1, 2, 3, 4];
        assert_eq!(b.le32(0), Some(0x04030201));
        assert_eq!(b.le16(usize::MAX), None);
        assert_eq!(b.le32(1), None);
        assert_eq!(utf16le(&[0, 0xd8]), "\u{fffd}");
        assert_eq!(decode(&[0xb2, 0xe2], 936), "测");
    }
}
