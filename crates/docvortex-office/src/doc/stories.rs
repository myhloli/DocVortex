//! 以 CP 区间连接正文、书签、批注、脚注与页眉页脚。
use super::*;
use binary::utf16le;
/// 解码扩展及传统字符串表，跳过每个字符串后的额外描述符。
fn strings(d: &[u8], b: &mut Budget) -> Result<Vec<String>> {
    let wide = d.le16(0) == Some(0xffff);
    let off = if wide { 2 } else { 0 };
    let width = if wide { 2 } else { 1 };
    let mut pos = off + 4;
    let mut out = vec![];
    let Some(extra) = d.le16(off + 2) else {
        return Ok(out);
    };
    for _ in 0..d.le16(off).unwrap_or_default() {
        let n = if wide {
            d.le16(pos)
        } else {
            d.get(pos).map(|v| *v as u16)
        };
        pos += width;
        let Some(n) = n.filter(|v| *v != 65535) else {
            out.push(String::new());
            continue;
        };
        let Some(bytes) = d.window(pos, n as usize * width) else {
            break;
        };
        out.push(if wide {
            utf16le(bytes)
        } else {
            binary::decode(bytes, 1252).into_owned()
        });
        pos += bytes.len() + extra as usize;
        b.charge(1)?
    }
    Ok(out)
}
/// 仅接受结束索引有效、不倒置的书签，忽略 Word 的返回位置标记。
pub fn bookmarks(fib: &Fib, table: &[u8], b: &mut Budget) -> Result<BTreeMap<usize, Vec<String>>> {
    let names = strings(fib.part(table, 21), b)?;
    let (starts, rows) = plc(fib.part(table, 22), 4, b)?;
    let (ends, _) = plc(fib.part(table, 23), 0, b)?;
    let mut out = BTreeMap::new();
    for ((name, row), start) in names.into_iter().zip(rows).zip(starts) {
        let i = row.le16(0).unwrap() as usize;
        if !name.is_empty()
            && !name.starts_with("_GoBack")
            && i + 1 < ends.len()
            && ends[i] >= start
        {
            out.entry(start).or_insert_with(Vec::new).push(name);
        }
    }
    Ok(out)
}
/// 读取批注作者表，单个名字有独立的长度上限。
fn authors(mut d: &[u8], b: &mut Budget) -> Result<Vec<String>> {
    let mut authors = vec![];
    while authors.len() < 32767 {
        let Some(n) = d.le16(0).filter(|n| *n < 56) else {
            break;
        };
        let Some(bytes) = d.window(2, 2 * n as usize) else {
            break;
        };
        b.charge(1)?;
        authors.push(utf16le(bytes).trim().into());
        d = &d[2 + bytes.len()..]
    }
    Ok(authors)
}
/// 段末位置必须按序，任何无效的节边界都退回完整正文。
fn ranges(fib: &Fib, table: &[u8], b: &mut Budget) -> Result<Vec<(usize, usize)>> {
    let (cp, rows) = plc(fib.part(table, 6), 12, b)?;
    let total = fib.counts[0];
    if rows.is_empty() || cp.windows(2).any(|p| p[0] > p[1] || p[0] > total) {
        return Ok(vec![(0, total)]);
    }
    Ok(cp.windows(2).map(|p| (p[0], p[1].min(total))).collect())
}
/// 按半开区间定位节，越界元素归入最后一节。
fn section(ranges: &[(usize, usize)], cp: usize) -> usize {
    let idx = ranges.partition_point(|&(_, end)| end <= cp);
    if ranges.get(idx).is_some_and(|&(s, _)| s <= cp) {
        idx
    } else {
        ranges.len() - 1
    }
}
struct Note {
    at: usize,
    start: usize,
    end: usize,
    label: usize,
    tail: bool,
}
impl Reader<'_> {
    /// 只把正文中可见的批注符号关联到对应的批注正文。
    fn comment_text(&mut self, cp: usize, start: usize, end: usize) -> Result<String> {
        let Some(&u) = self
            .text
            .units
            .get(self.text.index(cp))
            .filter(|u| u.cp == cp && u.c == '\x05')
        else {
            return Ok(String::new());
        };
        let font = self.font(u)?;
        if font.deleted || font.hidden {
            return Ok(String::new());
        }
        Ok(self
            .paragraphs(start, end, Story::Comment)?
            .iter()
            .map(|p| p.plain().trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n"))
    }
    /// 依据相对索引还原回复线程，缺失或越界的父批注视作根节点。
    fn comments(&mut self, f: &Fib, table: &[u8]) -> Result<()> {
        if f.counts[4] == 0 {
            return Ok(());
        }
        let (refs, rows) = plc(f.part(table, 4), 30, &mut self.b)?;
        let (pos, _) = plc(f.part(table, 5), 0, &mut self.b)?;
        if !rows.is_empty() && pos.len() == rows.len() + 2 {
            let authors = authors(f.part(table, 36), &mut self.b)?;
            let extra = f.part(table, 112);
            let base = f.base(4);
            let mut messages = IndexMap::new();
            let mut prev = 0;
            for (i, row) in rows.iter().enumerate() {
                let (cp, start, end) = (refs[i], pos[i], pos[i + 1]);
                if cp >= f.counts[0]
                    || messages.contains_key(&(cp as i64))
                    || start < prev
                    || start >= end
                    || end > f.counts[4]
                {
                    continue;
                }
                prev = end;
                let author = authors
                    .get(row.le16(20).unwrap() as usize)
                    .cloned()
                    .unwrap_or_default();
                let parent = if extra.len() == rows.len() * 18 && extra.le32(i * 18 + 6) != Some(0)
                {
                    i.checked_add_signed(extra.i32_le(i * 18 + 10).unwrap() as isize)
                        .filter(|&v| v < i)
                        .map(|v| refs[v] as i64)
                } else {
                    None
                };
                messages.insert(
                    cp as i64,
                    word_notes::Comment {
                        author,
                        parent,
                        text: self.comment_text(cp, base + start, base + end)?,
                    },
                );
            }
            self.comments.load(messages)
        }
        for name in self.bookmarks.values().flatten() {
            self.comments.reserve(name)
        }
        Ok(())
    }
    /// 脚注和尾注各自从一计数，保留引用位置与注释故事的对应关系。
    fn notes(&mut self, f: &Fib, table: &[u8]) -> Result<Vec<Note>> {
        let mut out = vec![];
        for (id, story, tail) in [(2, 1, false), (46, 5, true)] {
            let (cp, rows) = plc(f.part(table, id), 2, &mut self.b)?;
            let (pos, _) = plc(f.part(table, id + 1), 0, &mut self.b)?;
            let base = f.base(story);
            for (i, (at, p)) in cp
                .into_iter()
                .take(rows.len())
                .zip(pos.windows(2))
                .enumerate()
            {
                self.refs.insert(at, i + 1);
                out.push(Note {
                    at,
                    start: base + p[0],
                    end: base + p[1],
                    label: i + 1,
                    tail,
                })
            }
        }
        Ok(out)
    }
    /// 按偶数、奇数、首页的顺序读取六个页眉页脚故事，仅页眉向后继承。
    fn headers(&mut self, f: &Fib, table: &[u8], pages: &mut [Vec<Value>]) -> Result<()> {
        let d = f.part(table, 11);
        let mut parts = vec![];
        if d.len() >= 8 && d.len().is_multiple_of(4) {
            self.b.charge(d.len() / 4)?;
            let base = f.base(2);
            let cp = d
                .as_chunks::<4>()
                .0
                .iter()
                .map(|s| base + s.le32(0).unwrap() as usize)
                .collect::<Vec<_>>();
            parts.extend(cp.windows(2).filter(|v| v[0] <= v[1]).map(|v| (v[0], v[1])))
        }
        let mut inherited = None;
        for (i, page) in pages.iter_mut().enumerate() {
            let mut head = vec![];
            let mut foot = vec![];
            if let Some(group) = parts.get(6 + 6 * i..12 + 6 * i) {
                for j in [0, 1, 4, 2, 3, 5] {
                    let (start, end) = group[j];
                    let p = self.paragraphs(start, end, Story::Other)?;
                    if matches!(j, 0 | 1 | 4) {
                        head.extend(p)
                    } else {
                        foot.extend(p)
                    }
                }
            }
            if head.is_empty() {
                if let Some(p) = &inherited {
                    convert::auxiliary(page, "header", std::slice::from_ref(p))?
                }
            } else {
                convert::auxiliary(page, "header", &head)?;
                inherited = head.into_iter().next()
            }
            convert::auxiliary(page, "footer", &foot)?
        }
        Ok(())
    }
    /// 正文和浮动图按原始位置合流，补齐分节辅助内容后给批注最终编号。
    pub fn document(&mut self, f: &Fib, table: &[u8], word: &[u8]) -> Result<RawPages> {
        let notes = self.notes(f, table)?;
        self.comments(f, table)?;
        let p = self.paragraphs(0, f.counts[0], Story::Main)?;
        let floating = self.floating(f, table, word)?;
        let mut elements = tables::elements(&p, &mut self.b)?;
        for (cp, picture) in floating {
            elements.push((
                cp,
                convert::Element::Floating(Visual {
                    chart: None,
                    picture: Some(picture),
                }),
            ))
        }
        elements.sort_by_key(|(pos, item)| (*pos, matches!(item, convert::Element::Floating(_))));
        let ranges = ranges(f, table, &mut self.b)?;
        let mut parts = ranges.iter().map(|_| vec![]).collect::<Vec<_>>();
        for (cp, item) in elements {
            parts[section(&ranges, cp)].push(item)
        }
        let mut pages = parts
            .into_iter()
            .map(convert::page)
            .collect::<Result<Vec<_>>>()?;
        self.headers(f, table, &mut pages)?;
        let mut feet = ranges.iter().map(|_| vec![]).collect::<Vec<_>>();
        for note in notes {
            let mut ps = self.paragraphs(note.start, note.end, Story::Other)?;
            if let Some(p) = ps.first_mut() {
                p.runs.insert(
                    0,
                    Run {
                        text: format!("[{}] ", note.label),
                        ..Default::default()
                    },
                )
            }
            let idx = if note.tail {
                pages.len() - 1
            } else {
                section(&ranges, note.at)
            };
            feet[idx].extend(ps)
        }
        for (page, items) in pages.iter_mut().zip(feet) {
            convert::auxiliary(page, "page_footnote", &items)?
        }
        self.comments.append(&mut pages);
        raw_pages(pages)
    }
}
