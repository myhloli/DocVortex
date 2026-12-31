//! 样式表和 FKP 页面。属性按文件位置查找，文档样式继承采用迭代遍历防止循环。
use super::*;
use crate::binary::utf16le;
use sprm::{Font, Para};
#[derive(Default, Clone)]
pub struct Style {
    pub font: Font,
    pub para: Para,
    pub heading: Option<usize>,
    pub title: bool,
    pub toc: Option<usize>,
    pub code: bool,
}
struct Raw<'a> {
    sti: u16,
    name: String,
    base: u16,
    para: &'a [u8],
    font: &'a [u8],
}
/// 从 STD 的名称后读取偶数字节对齐的段落与字符属性。
fn raw(d: &[u8], offset: usize) -> Option<Raw<'_>> {
    let sti = d.le16(0)? & 4095;
    let second = d.le16(2)?;
    let count = d.le16(4)? & 15;
    let size = d.le16(offset)? as usize * 2;
    let name = utf16le(d.window(offset + 2, size)?);
    let mut cursor = offset + size + 4;
    let mut upx = vec![];
    for _ in 0..count {
        cursor += cursor % 2;
        let Some(n) = d.le16(cursor) else { break };
        let Some(slice) = d.window(cursor + 2, n as usize) else {
            break;
        };
        upx.push(slice);
        cursor += 2 + slice.len()
    }
    let first = upx.first().copied().unwrap_or_default();
    let (para, font) = match second & 15 {
        1 => (
            first.get(2..).unwrap_or_default(),
            upx.get(1).copied().unwrap_or_default(),
        ),
        2 => (&[][..], first),
        _ => (&[][..], &[][..]),
    };
    Some(Raw {
        sti,
        name,
        base: second >> 4,
        para,
        font,
    })
}
/// 结合内置样式 ID 和常用中英文名称识别标题、目录与代码。
fn resolve(style: &mut Style, r: &Raw<'_>, b: &mut Budget) -> Result<()> {
    style.para.apply(r.para, &[], b)?;
    style.font = style.font.apply(r.font, style.font, b)?;
    let name = r
        .name
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let level = |prefix: &str| {
        name.strip_prefix(prefix)
            .map(str::trim)
            .filter(|s| s.len() == 1)
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&v| v > 0)
    };
    style.heading = if (1..=9).contains(&r.sti) {
        Some(r.sti as usize)
    } else {
        level("heading").or_else(|| level("标题")).or(style.heading)
    };
    style.title |= r.sti == 15 || matches!(name.as_str(), "title" | "标题" | "文档标题");
    style.toc = level("toc")
        .or_else(|| level("目录"))
        .map(|n| n - 1)
        .or(style.toc);
    style.code |= ["code", "preformatted", "代码"]
        .iter()
        .any(|s| name.contains(s));
    Ok(())
}
/// 样式表缺项不影响已有样式解析，基类只求值一次。
fn stylesheet(d: &[u8], b: &mut Budget) -> Result<BTreeMap<u16, Style>> {
    let mut memo = BTreeMap::new();
    if d.len() < 8 {
        return Ok(memo);
    }
    let mut cursor = 2 + d.le16(0).unwrap() as usize;
    let n = d.le16(2).unwrap();
    let base = d.le16(4).unwrap().max(10) as usize;
    let mut all = BTreeMap::new();
    for id in 0..n {
        let Some(length) = d.le16(cursor) else { break };
        cursor += 2;
        if length == 0 {
            continue;
        }
        let Some(data) = d.window(cursor, length as usize) else {
            break;
        };
        cursor += data.len();
        b.charge(1)?;
        if let Some(r) = raw(data, base) {
            all.insert(id, r);
        }
    }
    for &id in all.keys() {
        let mut key = id;
        let mut chain = vec![];
        let mut seen = HashSet::new();
        let mut style = Style::default();
        while let Some(item) = all.get(&key) {
            if let Some(base) = memo.get(&key) {
                style = base.clone();
                break;
            }
            if !seen.insert(key) {
                break;
            }
            chain.push(key);
            if item.base == 4095 || item.base == key {
                break;
            }
            key = item.base;
        }
        for i in chain.into_iter().rev() {
            resolve(&mut style, &all[&i], b)?;
            memo.insert(i, style.clone());
        }
    }
    Ok(memo)
}
/// FFN 表按原始编号保存主字体名和字符集。
fn fonts(d: &[u8], b: &mut Budget) -> Result<Vec<(String, u8)>> {
    let mut out = vec![];
    if d.le16(2) != Some(0) {
        return Ok(out);
    }
    let mut pos = 4;
    for _ in 0..d.le16(0).unwrap() {
        b.charge(1)?;
        let Some(size) = d.get(pos) else { break };
        let Some(item) = d.window(pos, 1 + *size as usize).filter(|s| s.len() >= 42) else {
            break;
        };
        out.push((
            utf16le(&item[40..])
                .split('\0')
                .next()
                .unwrap_or_default()
                .into(),
            item[4],
        ));
        pos += item.len()
    }
    Ok(out)
}

struct Range<T> {
    start: usize,
    end: usize,
    value: T,
}
/// 区间起点升序排列，二分选择起点不晚于 FC 的最后一个区间。
fn find<T>(sorted: &[Range<T>], at: usize) -> Option<&T> {
    let idx = sorted.partition_point(|r| r.start <= at);
    sorted
        .get(idx.checked_sub(1)?)
        .filter(|r| at < r.end)
        .map(|r| &r.value)
}
#[derive(Default)]
struct ParagraphStyle {
    id: u16,
    delta: Para,
}
#[derive(Default)]
pub struct Formatting<'a> {
    styles: BTreeMap<u16, Style>,
    fallback: Style,
    pub fonts: Vec<(String, u8)>,
    chars: Vec<Range<&'a [u8]>>,
    paras: Vec<Range<ParagraphStyle>>,
}
impl<'a> Formatting<'a> {
    /// 从字符和段落的 BTE 索引定位 512 字节 FKP 页。
    pub fn read(
        fib: &Fib,
        word: &'a [u8],
        table: &[u8],
        data: &[u8],
        b: &mut Budget,
    ) -> Result<Self> {
        let mut result = Self {
            styles: stylesheet(fib.part(table, 1), b)?,
            ..Default::default()
        };
        for (key, width) in [(12, 1), (13, 13)] {
            let index = fib.part(table, key);
            if index.len() < 8 || !(index.len() - 4).is_multiple_of(8) {
                continue;
            }
            let count = (index.len() - 4) / 8;
            for j in 0..count {
                let page_no = index.le32((count + 1 + j) * 4).unwrap() & 0x3fffff;
                let Some(page) = word.window(page_no as usize * 512, 512) else {
                    continue;
                };
                let n = page[511] as usize;
                let base = (n + 1) * 4;
                if base + n * width > 511 {
                    continue;
                }
                for i in 0..n {
                    let start = page.le32(i * 4).unwrap() as usize;
                    let end = page.le32(i * 4 + 4).unwrap() as usize;
                    if end <= start {
                        continue;
                    }
                    let pos = page[base + i * width] as usize * 2;
                    let len = page[pos] as usize;
                    if width == 1 {
                        let value = if pos == 0 {
                            &[][..]
                        } else {
                            &page[pos + 1..(pos + 1 + len).min(512)]
                        };
                        result.chars.push(Range { start, end, value });
                    } else {
                        let mut value = ParagraphStyle::default();
                        if pos > 0 {
                            let (at, stop) = if len > 0 {
                                (pos + 1, pos + 2 * len)
                            } else {
                                (pos + 2, pos + 2 + 2 * page[pos + 1] as usize)
                            };
                            if let Some(body) = page.get(at..stop.min(511)).filter(|v| v.len() >= 2)
                            {
                                value.id = body.le16(0).unwrap();
                                value.delta.apply(&body[2..], data, b)?
                            }
                        }
                        result.paras.push(Range { start, end, value });
                    }
                    b.charge(1)?;
                }
            }
        }
        result.chars.sort_by_key(|r| r.start);
        result.paras.sort_by_key(|r| r.start);
        result.fonts = fonts(fib.part(table, 15), b)?;
        Ok(result)
    }
    /// 按文件偏移取原始字符属性供图像与符号解析复用。
    pub fn modifiers(&self, fc: usize) -> &[u8] {
        find(&self.chars, fc).copied().unwrap_or_default()
    }
    /// 依次套用字符样式、FKP 和分段修饰符。
    pub fn font(&self, fc: usize, prm: &[u8], b: &mut Budget) -> Result<Font> {
        let d = self.modifiers(fc);
        let id = sprm::style_id(d)
            .or_else(|| find(&self.paras, fc).map(|p| p.id))
            .unwrap_or(0);
        let base = self.styles.get(&id).unwrap_or(&self.fallback).font;
        base.apply(d, base, b)?.apply(prm, base, b)
    }
    /// 直接段落属性覆盖样式默认值，分段属性最后生效。
    pub fn paragraph(&self, fc: usize, prm: &[u8], b: &mut Budget) -> Result<(&Style, Para)> {
        let item = find(&self.paras, fc);
        let style = self
            .styles
            .get(&item.map_or(0, |p| p.id))
            .unwrap_or(&self.fallback);
        let mut para = style.para.clone();
        if let Some(p) = item {
            para.merge(&p.delta)
        }
        para.apply(prm, &[], b)?;
        Ok((style, para))
    }
}
