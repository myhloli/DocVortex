//! BIFF 的字符区可以在每条 CONTINUE 边界改变字符宽度，富文本索引始终为 UTF-16 单元数。
use super::*;
use crate::binary::{self, Bytes};

#[derive(Default)]
pub struct Decoded {
    pub text: String,
    starts: Vec<(u16, u16)>,
}
/// 保留换行和制表符，剔除 NUL 及不可见控制码。
pub fn clean(text: &str) -> String {
    crate::rich::newline(text)
        .chars()
        .filter(|&c| c >= ' ' || matches!(c, '\n' | '\t'))
        .collect()
}
/// 读取单元格内联样式使用的六个字体特征。
pub fn font(data: &[u8]) -> Font {
    if data.len() < 11 {
        return Font::default();
    }
    let flags = data.le16(2).unwrap();
    let escape = data.le16(8).unwrap();
    Font {
        bold: data.le16(6).unwrap() >= 700,
        italic: flags & 2 != 0,
        strike: flags & 8 != 0,
        underline: data[10] != 0,
        sup: escape == 1,
        sub: escape == 2,
    }
}
impl Decoded {
    /// 标记位置以 UTF-16 计数，落在代理对内部的边界移到完整字符之后。
    pub fn cell(&self, fonts: &[Font], format: Option<&str>) -> Cell {
        let text = number::text(&self.text, format);
        if text != self.text || self.starts.is_empty() || text.is_empty() {
            return Cell::plain(text);
        }
        let mut starts = self.starts.clone();
        starts.sort_by_key(|v| v.0);
        let mut offsets = Vec::with_capacity(text.len() + 1);
        offsets.push(0);
        for (at, c) in text.char_indices() {
            offsets.extend(std::iter::repeat_n(at + c.len_utf8(), c.len_utf16()))
        }
        let byte = |i: u16| offsets.get(i as usize).copied().unwrap_or(text.len());
        let mut cursor = 0;
        let mut html = String::new();
        for (i, &(start, font)) in starts.iter().enumerate() {
            let font = font as usize - usize::from(font >= 4);
            let Some(style) = fonts.get(font).filter(|v| **v != Font::default()) else {
                continue;
            };
            let start = byte(start);
            let end = starts.get(i + 1).map_or(text.len(), |p| byte(p.0));
            if end <= start {
                continue;
            }
            html.push_str(&ss::line_html(&text[cursor..start]));
            html.push_str(&style.wrap(ss::line_html(&text[start..end])));
            cursor = end;
        }
        if cursor == 0 {
            return Cell::plain(text);
        }
        html.push_str(&ss::line_html(&text[cursor..]));
        Cell {
            html: Some(html),
            ..Cell::plain(text)
        }
    }
}

/// 内存视图只借用各记录的载荷，固定宽度字段不跨越记录边界。
pub struct Segments<'a> {
    parts: &'a [&'a [u8]],
    index: usize,
    offset: usize,
}
impl<'a> Segments<'a> {
    /// 从首段的指定位置开始，例如 LABEL 先跳过单元格坐标。
    pub fn new(parts: &'a [&'a [u8]], offset: usize) -> Self {
        Self {
            parts,
            index: 0,
            offset,
        }
    }
    /// 返回当前段中尚未消费的部分，空段不主动跳过。
    fn rest(&self) -> &'a [u8] {
        self.parts
            .get(self.index)
            .and_then(|s| s.get(self.offset..))
            .unwrap_or_default()
    }
    /// 跳过已耗尽的片段后读取完整字段。
    fn read(&mut self, n: usize) -> Option<&'a [u8]> {
        while self.index < self.parts.len() && self.rest().is_empty() {
            self.index += 1;
            self.offset = 0
        }
        let data = self.rest().get(..n)?;
        self.offset += n;
        Some(data)
    }
    /// 跨片段读取或跳过任意长度的字节串，不按来源声明直接分配大块内存。
    fn span(&mut self, mut n: usize, save: bool) -> Option<Vec<u8>> {
        let mut v = vec![];
        while n > 0 {
            let take = n.min(self.rest().len().max(1));
            let data = self.read(take)?;
            if save {
                v.extend_from_slice(data)
            }
            n -= take
        }
        Some(v)
    }
    /// 读取字体切换点，遇到尾部截断时保留已有区间。
    fn runs(&mut self, len: u16, max: u16) -> Vec<(u16, u16)> {
        let mut positions = vec![];
        for _ in 0..len {
            let Some(data) = self.span(4, true) else {
                break;
            };
            let pos = data.le16(0).unwrap();
            if pos <= max {
                positions.push((pos, data.le16(2).unwrap()))
            }
        }
        positions
    }
    /// BIFF5 使用指定代码页，BIFF8 在字符区跨段时读取新增的压缩状态字节。
    pub fn string(&mut self, biff8: bool, cp: u16, short: bool, rich: bool) -> Option<Decoded> {
        let count = if short {
            u16::from(self.read(1)?[0])
        } else {
            self.read(2)?.le16(0)?
        };
        if !biff8 {
            let data = self.span(count as usize, true)?;
            return Some(Decoded {
                text: clean(&binary::decode(&data, cp)),
                starts: vec![],
            });
        }
        let flags = self.read(1)?[0];
        let mut wide = flags & 1 != 0;
        let runs = if rich && flags & 8 != 0 {
            self.read(2)?.le16(0)?
        } else {
            0
        };
        let extra = if rich && flags & 4 != 0 {
            self.read(4)?.le32(0)?
        } else {
            0
        };
        let mut raw = Vec::new();
        let mut left = count as usize;
        while left > 0 {
            if self.rest().is_empty() {
                wide = self.read(1)?[0] & 1 != 0
            }
            let width = 1 + usize::from(wide);
            let take = (self.rest().len() / width).min(left);
            if take == 0 {
                return None;
            }
            let bytes = self.read(take * width)?;
            if wide {
                raw.extend_from_slice(bytes)
            } else {
                raw.extend(bytes.iter().flat_map(|b| [*b, 0]))
            }
            left -= take
        }
        let starts = self.runs(runs, count);
        self.span(extra as usize, false);
        Some(Decoded {
            text: clean(&binary::utf16le(&raw)),
            starts,
        })
    }
}
/// 共享字符串表中的计数只作迭代上限，遇到首个不可恢复的截断即停止。
pub fn sst(parts: &[&[u8]]) -> Vec<Decoded> {
    let mut stream = Segments::new(parts, 0);
    if stream.read(4).is_none() {
        return vec![];
    }
    let count = stream.read(4).and_then(|v| v.le32(0)).unwrap_or_default();
    (0..count)
        .map_while(|_| stream.string(true, 1252, false, true))
        .collect()
}
/// RSTRING 的字体表独立放在普通 LABEL 文本之后。
pub fn label(parts: &[&[u8]], g: &Globals, rich: bool) -> Option<Decoded> {
    if parts.first()?.len() < 6 {
        return None;
    }
    let mut stream = Segments::new(parts, 6);
    let mut s = stream.string(g.biff8, g.codepage, false, false)?;
    if rich && let Some(n) = stream.read(2).and_then(|v| v.le16(0)) {
        s.starts = stream.runs(n, u16::MAX)
    }
    Some(s)
}
/// TXO 的字符段与格式段各自从下一条 CONTINUE 开始。
pub fn textbox(data: &[u8], parts: &[&[u8]], fonts: &[Font]) -> Option<Cell> {
    let count = data.le16(10)?;
    let size = data.le16(12)? as usize;
    let mut left = count as usize;
    let mut raw = vec![];
    let mut i = 0;
    while i < parts.len() && left > 0 {
        let segment = parts[i];
        i += 1;
        let Some((&flag, bytes)) = segment.split_first() else {
            continue;
        };
        if flag & 1 != 0 {
            let n = left.min(bytes.len() / 2);
            raw.extend_from_slice(&bytes[..n * 2]);
            left -= n
        } else {
            let n = left.min(bytes.len());
            raw.extend(bytes[..n].iter().flat_map(|b| [*b, 0]));
            left -= n
        }
    }
    let mut starts = vec![];
    let mut stream = Segments::new(&parts[i..], 0);
    for _ in 0..size / 8 {
        let Some(row) = stream.span(8, true) else {
            break;
        };
        let start = row.le16(0)?;
        if start <= count {
            starts.push((start, row.le16(2)?))
        }
    }
    Some(
        Decoded {
            text: clean(&binary::utf16le(&raw)),
            starts,
        }
        .cell(fonts, None),
    )
}
