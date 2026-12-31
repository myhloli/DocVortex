//! WordDocument 的文件信息块、字符位置表及分段文本。
//! CP 表示 Word 中的逻辑字符位置，FC 表示 WordDocument 流中的字节位置。
use super::*;
use std::sync::Arc;
#[derive(Default)]
pub struct Fib {
    pub flags: u16,
    lid: u16,
    start: usize,
    end: usize,
    pub counts: [usize; 8],
    pairs: Vec<(usize, usize)>,
}
/// 从 FIB 的变长数组读取指定宽度，先验证整段再逐项解析。
fn array<'a>(
    d: &'a [u8],
    pos: &mut usize,
    width: usize,
    field: &str,
    label: &str,
) -> Result<&'a [u8]> {
    let n = d
        .le16(*pos)
        .ok_or_else(|| malformed(format!("truncated FIB {field}")))? as usize;
    *pos += 2;
    let part = d
        .window(*pos, n * width)
        .ok_or_else(|| malformed(format!("truncated FIB {label}")))?;
    *pos += part.len();
    Ok(part)
}
impl Fib {
    /// 核对文档版本，再按 FIB 的偏移长度表定位各故事流及样式信息。
    pub fn read(d: &[u8]) -> Result<Self> {
        if d.len() < 34 {
            return Err(malformed("WordDocument FIB is truncated"));
        }
        if d.le16(0) != Some(0xa5ec) {
            return Err(malformed("WordDocument FIB magic is invalid"));
        }
        let version = d.le16(2).unwrap();
        if version < 193 {
            return Err(malformed(format!(
                "Word 95 or earlier nFib is unsupported: 0x{version:04X}"
            )));
        }
        let mut pos = 32;
        let rgw = array(d, &mut pos, 2, "csw", "FibRgW")?;
        let mut lw = array(d, &mut pos, 4, "cslw", "FibRgLw")?;
        let mut pairs = array(d, &mut pos, 8, "cbRgFcLcb", "FibRgFcLcb")?;
        if pos + 2 <= d.len() {
            array(d, &mut pos, 2, "cswNew", "FibRgCswNew")?;
        }
        if lw.len() <= 12 {
            lw = d
                .window(64, 44)
                .ok_or_else(|| malformed("FIB does not contain ccpText"))?;
            if pairs.is_empty() && d.len() >= 898 {
                pairs = &d[154..898]
            }
        }
        let flags = d.le16(10).unwrap();
        let mut lid = d.le16(6).unwrap();
        if flags & 0x4000 != 0
            && let Some(v) = d
                .le16(60)
                .filter(|&v| v != 0)
                .or_else(|| rgw.le16(26).filter(|&v| v != 0))
        {
            lid = v
        }
        Ok(Self {
            flags,
            lid,
            start: d.le32(24).unwrap() as usize,
            end: d.le32(28).unwrap() as usize,
            counts: std::array::from_fn(|i| lw.le32((i + 3) * 4).unwrap_or_default() as usize),
            pairs: pairs
                .as_chunks::<8>()
                .0
                .iter()
                .map(|p| (p.le32(0).unwrap() as usize, p.le32(4).unwrap() as usize))
                .collect(),
        })
    }
    /// 缺失的可选字段使用长度为零的范围。
    pub fn pair(&self, i: usize) -> (usize, usize) {
        self.pairs.get(i).copied().unwrap_or_default()
    }
    /// 只有完整落在表流内的区域才会交给对应解析器。
    pub fn part<'a>(&self, table: &'a [u8], i: usize) -> &'a [u8] {
        let (at, len) = self.pair(i);
        table.window(at, len).unwrap_or_default()
    }
    /// 各独立故事按主文、脚注、页眉、宏、批注、尾注、文本框顺序连续存储。
    pub fn base(&self, i: usize) -> usize {
        self.counts[..i].iter().sum()
    }
}
/// PLC 数组前半为 n+1 个 CP，后半为 n 个定长描述符。
pub fn plc<'a>(d: &'a [u8], size: usize, b: &mut Budget) -> Result<(Vec<usize>, Vec<&'a [u8]>)> {
    if d.len() < 4 || !(d.len() - 4).is_multiple_of(size + 4) {
        return Ok(Default::default());
    }
    let n = (d.len() - 4) / (size + 4);
    b.charge(n + 1)?;
    let bytes = (n + 1) * 4;
    Ok((
        (0..=n).map(|i| d.le32(i * 4).unwrap() as usize).collect(),
        (0..n)
            .map(|i| &d[bytes + i * size..bytes + (i + 1) * size])
            .collect(),
    ))
}
pub struct Piece {
    start: usize,
    end: usize,
    fc: usize,
    compressed: bool,
    pub prm: Arc<[u8]>,
}
/// 短属性修改符映射到相同语义的 SPRM，复杂修改符引用已有属性段。
fn modifier(prm: u16, records: &[Arc<[u8]>]) -> Arc<[u8]> {
    if prm & 1 != 0 {
        return records
            .get((prm >> 1) as usize)
            .cloned()
            .unwrap_or_default();
    }
    let op: u16 = match (prm >> 1) & 127 {
        12 => 9738,
        24 => 9238,
        25 => 9239,
        85 => 2101,
        86 => 2102,
        87 => 2103,
        120 => 9792,
        _ => return Arc::default(),
    };
    let [a, b] = op.to_le_bytes();
    Arc::from([a, b, (prm >> 8) as u8])
}
/// 解析 PlcPcd，压缩片段的字节位置需要去掉标志位并除以二。
fn piece_table(d: &[u8], records: &[Arc<[u8]>], b: &mut Budget) -> Result<Vec<Piece>> {
    if d.len() < 16 || !(d.len() - 4).is_multiple_of(12) {
        return Err(malformed("DOC piece table is empty or malformed"));
    }
    let len = (d.len() - 4) / 12;
    b.charge(len)?;
    let mut pieces = vec![];
    for i in 0..len {
        let start = d.le32(i * 4).unwrap() as usize;
        let end = d.le32(i * 4 + 4).unwrap() as usize;
        if start > end {
            return Err(malformed("DOC piece CP values are not ordered"));
        }
        let at = (len + 1) * 4 + i * 8;
        let raw = d.le32(at + 2).unwrap();
        let compressed = raw & 0x40000000 != 0;
        let fc = ((raw & 0x3fffffff) >> u32::from(compressed)) as usize;
        let prm = modifier(d.le16(at + 6).unwrap(), records);
        pieces.push(Piece {
            start,
            end,
            fc,
            compressed,
            prm,
        });
    }
    Ok(pieces)
}
/// 读取 CLX 的属性组和分段表，非复杂文档才允许使用旧的单段范围。
fn pieces(fib: &Fib, table: &[u8], b: &mut Budget) -> Result<Vec<Piece>> {
    let (offset, len) = fib.pair(33);
    if len == 0 {
        if fib.flags & 4 != 0 {
            return Err(malformed("complex DOC is missing its CLX piece table"));
        }
        let end = fib.end.saturating_sub(fib.start).min(fib.counts[0]);
        if end == 0 {
            return Ok(vec![]);
        }
        return Ok(vec![Piece {
            start: 0,
            end,
            fc: fib.start,
            compressed: true,
            prm: Arc::default(),
        }]);
    }
    let d = table
        .window(offset, len)
        .ok_or_else(|| malformed("DOC CLX range is out of bounds"))?;
    let mut pos = 0;
    let mut records = vec![];
    while pos < d.len() {
        match d[pos] {
            1 => {
                let n = d
                    .le16(pos + 1)
                    .ok_or_else(|| malformed("DOC CLX Prc is truncated"))?
                    as usize;
                let s = d
                    .window(pos + 3, n)
                    .ok_or_else(|| malformed("DOC CLX Prc exceeds its range"))?;
                b.charge(1)?;
                records.push(Arc::from(s));
                pos += 3 + n
            }
            2 => {
                let n = d
                    .le32(pos + 1)
                    .ok_or_else(|| malformed("DOC CLX Pcdt is truncated"))?
                    as usize;
                return piece_table(
                    d.window(pos + 5, n)
                        .ok_or_else(|| malformed("DOC PlcPcd exceeds CLX"))?,
                    &records,
                    b,
                );
            }
            _ => return Err(malformed("DOC CLX contains an unknown record")),
        }
    }
    Err(malformed("DOC CLX does not contain a Pcdt"))
}
/// 压缩片段使用 Windows 语言标识对应的代码页。
fn codepage(lid: u16) -> u16 {
    match lid & 1023 {
        17 => 932,
        18 => 949,
        4 if matches!(lid, 1028 | 3076 | 5124 | 31748) => 950,
        4 => 936,
        1 | 32 | 41 => 1256,
        2 | 25 | 34 | 35 => 1251,
        5 | 14 | 21 | 24 | 26 | 27 | 36 => 1250,
        8 => 1253,
        13 => 1255,
        30 => 874,
        31 | 44 => 1254,
        37..=39 => 1257,
        42 => 1258,
        _ => 1252,
    }
}
/// 东亚压缩文本单独记录双字节字符相对原文的位置。
fn lead(cp: u16, c: u8) -> bool {
    match cp {
        932 => matches!(c,129..=159|224..=252),
        936 | 949 | 950 => (129..=254).contains(&c),
        _ => false,
    }
}
#[derive(Clone, Copy)]
pub struct Unit {
    pub c: char,
    pub cp: usize,
    pub fc: usize,
    pub piece: usize,
}
pub struct Text {
    pub pieces: Vec<Piece>,
    pub units: Vec<Unit>,
}
impl Text {
    /// 文本字符与源字节范围同步推进，代理对占两个 CP 和四个文件字节。
    pub fn read(word: &[u8], table: &[u8], fib: &Fib, b: &mut Budget) -> Result<Self> {
        let pieces = pieces(fib, table, b)?;
        let max = fib.base(8);
        let codec = codepage(fib.lid);
        if pieces.is_empty() && max != 0 {
            return Err(malformed("DOC contains no recoverable text pieces"));
        }
        let mut units = vec![];
        for (piece, p) in pieces.iter().enumerate() {
            if p.start >= max {
                break;
            }
            let n = p.end.min(max) - p.start;
            let Some(data) = word.window(p.fc, if p.compressed { n } else { n * 2 }) else {
                continue;
            };
            b.charge(n)?;
            if p.compressed {
                let mut i = 0;
                while i < data.len() {
                    let width = 1 + usize::from(i + 1 < data.len() && lead(codec, data[i]));
                    let emit = |c| Unit {
                        c,
                        cp: p.start + i,
                        fc: p.fc + i,
                        piece,
                    };
                    if data[i] < 128 {
                        units.push(emit(data[i] as char))
                    } else {
                        units.extend(binary::decode(&data[i..i + width], codec).chars().map(emit))
                    }
                    i += width
                }
            } else {
                let mut i = 0;
                for ch in char::decode_utf16(
                    data.as_chunks::<2>()
                        .0
                        .iter()
                        .copied()
                        .map(u16::from_le_bytes),
                ) {
                    let c = ch.unwrap_or(char::REPLACEMENT_CHARACTER);
                    units.push(Unit {
                        c,
                        cp: p.start + i,
                        fc: p.fc + i * 2,
                        piece,
                    });
                    i += c.len_utf16()
                }
            }
        }
        Ok(Self { pieces, units })
    }
    /// 逻辑位置落在复合字符内部时，取其后第一个完整字符。
    pub fn index(&self, cp: usize) -> usize {
        self.units.partition_point(|v| v.cp < cp)
    }
}
