//! PowerPoint 的母版层级、段落和字符例外样式以及 PPT9 编号。
use super::*;
use docvortex_schema::InlineStyle as S;

#[derive(Clone, Copy, Default)]
struct Font {
    bold: Option<bool>,
    italic: Option<bool>,
    underline: Option<bool>,
    strike: bool,
    baseline: Option<i16>,
    slot: usize,
}
#[derive(Clone, Copy, Default)]
pub struct Level {
    pub bullet: Option<bool>,
    font: Font,
}
#[derive(Default, Clone, Copy)]
pub struct Para {
    pub depth: usize,
    pub bullet: Option<bool>,
}
#[derive(Default)]
pub struct Runs {
    paragraphs: Vec<(usize, Para)>,
    characters: Vec<(usize, Font)>,
}
/// 从属性掩码恢复项目符号状态，制表位按实际数量跳过。
fn paragraph(d: &[u8], cursor: &mut usize) -> Option<Option<bool>> {
    let m = d.le32(*cursor)?;
    *cursor += 4;
    let mut bullet = None;
    if m & 15 != 0 {
        let flags = d.le16(*cursor)?;
        *cursor += 2;
        if m & 1 != 0 {
            bullet = Some(flags & 1 != 0)
        }
    }
    for (mask, len) in [
        (128, 2),
        (16, 2),
        (64, 2),
        (32, 4),
        (2048, 2),
        (4096, 2),
        (8192, 2),
        (16384, 2),
        (256, 2),
        (1024, 2),
        (32768, 2),
    ] {
        if m & mask != 0 {
            *cursor += len
        }
    }
    if m & 0x100000 != 0 {
        *cursor += 2 + d.le16(*cursor)? as usize * 4
    }
    for mask in [65536, 917504, 2097152] {
        if m & mask != 0 {
            *cursor += 2
        }
    }
    (*cursor <= d.len()).then_some(bullet)
}
/// 属性掩码决定显式关闭还是继承，字符标志的高位还包含 PPT9 样式槽。
fn character(d: &[u8], cursor: &mut usize) -> Option<Font> {
    let m = d.le32(*cursor)?;
    *cursor += 4;
    let mut font = Font::default();
    if m & 0xffff != 0 {
        let flags = d.le16(*cursor)?;
        *cursor += 2;
        let bit = |f: u16| (m & u32::from(f) != 0).then_some(flags & f != 0);
        font = Font {
            bold: bit(1),
            italic: bit(2),
            underline: bit(4),
            strike: bit(256) == Some(true),
            baseline: None,
            slot: usize::from(flags >> 10 & 15),
        }
    }
    for mask in [65536, 2097152, 4194304, 8388608, 131072] {
        if m & mask != 0 {
            *cursor += 2
        }
    }
    if m & 262144 != 0 {
        *cursor += 4
    }
    if m & 524288 != 0 {
        font.baseline = Some(d.i16_le(*cursor)?);
        *cursor += 2
    }
    (*cursor <= d.len()).then_some(font)
}
/// 读取限定数量的母版层级，末尾损坏不会丢掉前面层级。
pub fn levels(d: &[u8], instance: u16) -> Vec<Level> {
    let mut cursor = 2;
    (0..d.le16(0).unwrap_or_default().min(10))
        .map_while(|_| {
            if instance >= 5 {
                cursor += 2
            }
            let bullet = paragraph(d, &mut cursor)?;
            let font = character(d, &mut cursor)?;
            Some(Level { bullet, font })
        })
        .collect()
}
/// 以累计的 UTF-16 结束偏移为边界查找对应样式。
fn value<T: Copy + Default>(runs: &[(usize, T)], offset: usize) -> T {
    runs.get(runs.partition_point(|v| v.0 <= offset))
        .map(|v| v.1)
        .unwrap_or_default()
}
impl Runs {
    /// 保留末尾的虚拟段落结束位，段落记录之后紧跟字符记录。
    pub fn parse(d: &[u8], len: usize) -> Self {
        let mut result = Self::default();
        let mut cursor = 0;
        let mut covered = 0;
        while covered <= len {
            let (Some(count), Some(depth)) = (d.le32(cursor), d.le16(cursor + 4)) else {
                break;
            };
            cursor += 6;
            let Some(bullet) = paragraph(d, &mut cursor) else {
                return result;
            };
            covered += count as usize;
            result.paragraphs.push((
                covered,
                Para {
                    depth: depth.min(8) as usize,
                    bullet,
                },
            ));
            if count == 0 {
                break;
            }
        }
        covered = 0;
        while covered <= len {
            let Some(count) = d.le32(cursor) else { break };
            cursor += 4;
            let Some(style) = character(d, &mut cursor) else {
                break;
            };
            covered += count as usize;
            result.characters.push((covered, style));
            if count == 0 {
                break;
            }
        }
        result
    }
    /// 样式层级超过母版记录时继承最后一级。
    fn base(&self, at: usize, levels: &[Level]) -> (Para, Level) {
        let p = value(&self.paragraphs, at);
        (
            p,
            levels
                .get(p.depth)
                .or_else(|| levels.last())
                .copied()
                .unwrap_or_default(),
        )
    }
    /// 列表层级和编号槽从段首确定。
    pub fn list(&self, at: usize, levels: &[Level]) -> (usize, bool, usize) {
        let (p, master) = self.base(at, levels);
        (
            p.depth,
            p.bullet.or(master.bullet) == Some(true),
            value(&self.characters, at).slot,
        )
    }
    /// 显式样式优于母版样式，链接在未设置下划线时自动加下划线。
    pub fn resolve(&self, at: usize, levels: &[Level], link: bool) -> Vec<S> {
        let base = self.base(at, levels).1.font;
        let font = value(&self.characters, at);
        let height = font.baseline.or(base.baseline).unwrap_or_default();
        [
            (S::Bold, font.bold.or(base.bold) == Some(true)),
            (S::Italic, font.italic.or(base.italic) == Some(true)),
            (
                S::Underline,
                font.underline
                    .unwrap_or(link || base.underline == Some(true)),
            ),
            (S::Strikethrough, font.strike),
            (S::Superscript, height > 0),
            (S::Subscript, height < 0),
        ]
        .into_iter()
        .filter_map(|(s, b)| b.then_some(s))
        .collect()
    }
}
type Numbering = Vec<(Option<bool>, Option<i64>)>;
/// 只接受结构完整的 PPT9 编号槽，未知字段到此为止。
fn slots(d: &[u8]) -> Numbering {
    let mut at = 0;
    (0..16)
        .map_while(|_| {
            let mask = d.le32(at)?;
            if mask & !0x3800000 != 0 {
                return None;
            }
            at += 4;
            if mask & 0x800000 != 0 {
                at += 2
            }
            let mut flag = None;
            let mut start = None;
            if mask & 0x2000000 != 0 {
                flag = Some(d.i16_le(at)? == 1);
                at += 2
            }
            if mask & 0x1000000 != 0 {
                start = Some(i64::from(d.le16(at + 2)?));
                at += 4
            }
            if d.le32(at)? != 0 {
                return None;
            }
            let info = d.le32(at + 4)?;
            at += 8;
            for (bit, width) in [(0, 2), (1, 2), (2, 2), (5, 4), (6, 2)] {
                if info & (1 << bit) != 0 {
                    at += width
                }
            }
            (info & 512 == 0 && at <= d.len()).then_some((flag, start))
        })
        .collect()
}
/// 编号扩展位于形状的二进制标签中，须同时验证标记和记录类型。
pub fn numbering(shape: Record<'_>, b: &mut Budget) -> Result<Numbering> {
    let mut items = Records::ppt(shape);
    while let Some(tag) = items.next(b)? {
        if tag.kind != 5002 || tag.version != 15 {
            continue;
        }
        let children = children(tag, b)?;
        if children
            .iter()
            .any(|c| c.kind == 4026 && wide(c.data) == "___PPT9")
            && let Some(blob) = children.iter().find(|c| c.kind == 5003)
            && let Some(atom) = record_at(blob.data, 0, b, false)?.filter(|a| a.kind == 4012)
        {
            return Ok(slots(atom.data));
        }
    }
    Ok(vec![])
}
