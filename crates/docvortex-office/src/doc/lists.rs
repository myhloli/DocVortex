//! 二进制 Word 列表定义、覆盖实例和按 LSID 共享的多级计数。
use super::*;
use std::sync::Arc;
#[derive(Clone)]
struct Level {
    kind: u8,
    start: u64,
    restart: Option<u8>,
    template: Arc<str>,
}
impl Default for Level {
    /// 缺失的列表定义沿用普通无序项目。
    fn default() -> Self {
        Self {
            kind: 23,
            start: 1,
            restart: None,
            template: Arc::default(),
        }
    }
}
type Levels = [Level; 9];
struct Definition {
    id: u32,
    levels: Levels,
    overrides: [Option<u64>; 9],
}
#[derive(Default)]
pub struct Lists {
    defs: HashMap<u16, Definition>,
    counters: HashMap<u32, [Option<u64>; 9]>,
}
pub struct Info {
    pub id: u32,
    pub level: usize,
    pub start: Option<u64>,
    pub label: String,
}
use crate::rich::word_marker as marker;
/// 只把占位表明确指定的控制字符当作层号，其他不可印字符不写入标签。
fn level(d: &[u8], pos: &mut usize) -> Option<Level> {
    let h = d.window(*pos, 28)?;
    let at = *pos + 28 + h[24] as usize + h[25] as usize;
    let n = d.le16(at)? as usize;
    let text = d.window(at + 2, 2 * n)?;
    *pos = at + 2 + 2 * n;
    let template = if matches!(h[4], 23 | 255) {
        String::new()
    } else {
        String::from_utf16_lossy(
            &(0..n)
                .filter_map(|i| {
                    let v = text.le16(2 * i)?;
                    (v >= 32 || (v <= 8 && i < 255 && h[6..15].contains(&((i + 1) as u8))))
                        .then_some(v)
                })
                .collect::<Vec<_>>(),
        )
    };
    Some(Level {
        kind: h[4],
        start: h.le32(0)? as u64,
        restart: (h[5] & 8 != 0).then_some(h[26]),
        template: template.into(),
    })
}
/// 列表头的长度不包含紧随其后的可变长层级描述。
fn levels(d: &[u8], mut pos: usize, b: &mut Budget) -> Result<HashMap<u32, Levels>> {
    let mut defs = HashMap::new();
    let count = d.le16(0).unwrap_or_default() as usize;
    let size = count * 28;
    if pos < size + 2 {
        return Ok(defs);
    }
    let Some(headers) = d.window(2, size) else {
        return Ok(defs);
    };
    b.charge(count)?;
    for h in headers.as_chunks::<28>().0 {
        let simple = h[26] & 1 != 0;
        let mut ls = Levels::default();
        for item in ls.iter_mut().take(if simple { 1 } else { 9 }) {
            let Some(l) = level(d, &mut pos) else {
                return Ok(defs);
            };
            *item = l;
            b.charge(1)?
        }
        if simple {
            let first = ls[0].clone();
            ls.fill(first)
        }
        defs.insert(h.le32(0).unwrap(), ls);
    }
    Ok(defs)
}
impl Lists {
    /// 将实例格式和起始值覆盖叠加到原始定义，格式缺失时保留项目符号。
    pub fn read(fib: &Fib, table: &[u8], b: &mut Budget) -> Result<Self> {
        let (off, size) = fib.pair(73);
        let base = levels(table.get(off..).unwrap_or_default(), size, b)?;
        let d = fib.part(table, 74);
        let n = d.le32(0).unwrap_or_default() as usize;
        let mut result = Self::default();
        let Some(headers) = d.window(4, n * 16) else {
            return Ok(result);
        };
        b.charge(n)?;
        let mut pos = 4 + n * 16;
        for (i, h) in headers
            .as_chunks::<16>()
            .0
            .iter()
            .enumerate()
            .take(u16::MAX as usize)
        {
            let id = h.le32(0).unwrap();
            let mut levels = base.get(&id).cloned().unwrap_or_default();
            let mut overrides = [None; 9];
            for _ in 0..h[12] {
                let Some(r) = d.window(pos, 8) else { break };
                pos += 8;
                b.charge(1)?;
                let j = (r[4] & 15) as usize;
                let start = r[4] & 16 != 0;
                if r[4] & 32 != 0 {
                    let Some(l) = level(d, &mut pos) else { break };
                    if j < 9 {
                        levels[j] = l
                    }
                } else if j < 9 && start {
                    levels[j].start = r.le32(0).unwrap() as u64
                }
                if j < 9 && start {
                    overrides[j] = Some(levels[j].start)
                }
            }
            result.defs.insert(
                (i + 1) as u16,
                Definition {
                    id,
                    levels,
                    overrides,
                },
            );
        }
        Ok(result)
    }
    /// 每个实例的覆盖值只消费一次，父层推进时按下级重启条件重置。
    pub fn item(&mut self, key: u16, ilvl: u8) -> Result<Option<Info>> {
        if matches!(key, 0 | 63489) {
            return Ok(None);
        }
        let i = ilvl.min(8) as usize;
        let mut info = Info {
            id: !(key as u32),
            level: i,
            start: None,
            label: String::new(),
        };
        let Some(def) = self.defs.get_mut(&key) else {
            return Ok(Some(info));
        };
        info.id = def.id;
        let l = &def.levels[i];
        match l.kind {
            255 => return Ok(None),
            23 => return Ok(Some(info)),
            _ => (),
        }
        let counters = self.counters.entry(def.id).or_default();
        let value = def.overrides[i]
            .take()
            .unwrap_or_else(|| counters[i].map_or(l.start, |x| x + 1));
        counters[i] = Some(value);
        info.start = Some(value);
        for (counter, level) in counters.iter_mut().zip(&def.levels).skip(i + 1) {
            if level.restart.is_none_or(|v| ilvl < v) {
                *counter = None
            }
        }
        info.label = if l.template.is_empty() {
            format!("{}.", marker(l.kind, value))
        } else {
            let mut text = String::new();
            let mut cache: [Option<String>; 9] = Default::default();
            for c in l.template.chars() {
                if let Some(source) = def.levels.get(c as usize) {
                    let j = c as usize;
                    text.push_str(cache[j].get_or_insert_with(|| {
                        marker(source.kind, counters[j].unwrap_or(source.start))
                    }))
                } else {
                    text.push(c)
                }
                if text.len() > 64 * 1024 * 1024 {
                    return Err(over("DOC list label exceeds text limit"));
                }
            }
            text.trim().to_string()
        };
        Ok(Some(info))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 共享编号表的不同实例只在首次进入时使用自身覆盖值。
    #[test]
    fn override_once() {
        let mut lists = Lists::default();
        for (key, n) in [(1, 4), (2, 7)] {
            let mut levels = Levels::default();
            levels[0] = Level {
                kind: 1,
                ..Default::default()
            };
            levels[1] = Level {
                kind: 4,
                template: "\x00.\x01)".into(),
                ..Default::default()
            };
            let mut overrides = [None; 9];
            overrides[0] = Some(n);
            lists.defs.insert(
                key,
                Definition {
                    id: 5,
                    levels,
                    overrides,
                },
            );
        }
        for (key, i, label) in [
            (1, 0, "IV."),
            (1, 1, "IV.a)"),
            (1, 1, "IV.b)"),
            (2, 0, "VII."),
            (1, 0, "VIII."),
            (1, 1, "VIII.a)"),
        ] {
            assert_eq!(lists.item(key, i).unwrap().unwrap().label, label)
        }
    }
}
