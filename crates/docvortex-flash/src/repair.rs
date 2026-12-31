//! PDFium 映射错误的可选逐页回调。字符内容可更新，原始序号、字体和侧表始终由原件提供。
use super::*;
use docvortex_common::content::text::split_lines;
use std::collections::BTreeSet;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UnicodeErrorLineCandidate {
    pub candidate_id: usize,
    pub page_index: usize,
    pub bbox: Box4,
    pub angle: i32,
    pub text: String,
}
/// 调用方可返回部分编号的转录，未返回的编号保持原样。
pub type UnicodeErrorLineRepairer<'a> =
    dyn FnMut(&[UnicodeErrorLineCandidate]) -> Result<BTreeMap<usize, String>> + 'a;
pub(crate) struct Context<'a> {
    pub next: usize,
    pub callback: &'a mut UnicodeErrorLineRepairer<'a>,
}
struct Evidence<'a> {
    errors: &'a BTreeSet<usize>,
    tight: &'a BTreeMap<usize, Box4>,
}
impl Evidence<'_> {
    /// 即使解码得到空白，若映射错误并有真实墨迹仍视为可见字符。
    fn visible(&self, c: &Char) -> bool {
        !c.text.trim_matches(ucd::is_space).is_empty()
            || self.errors.contains(&c.char_idx)
                && geo::normalize(self.tight.get(&c.char_idx).copied(), true).is_some()
    }
    /// 局部识别沿阅读方向排除空格，同时保留另一方向的整行范围。
    fn target(&self, l: &Item, size: Size) -> Option<(Box4, std::ops::Range<usize>)> {
        if !l
            .chars
            .iter()
            .any(|c| self.errors.contains(&c.char_idx) && self.visible(c))
        {
            return None;
        }
        let mut visible = l.chars.iter().enumerate().filter(|(_, c)| self.visible(c));
        let (start, first) = visible.next()?;
        let mut end = start + 1;
        let mut b = geo::normalize(Some(first.bbox.0), true);
        for (i, c) in visible {
            end = i + 1;
            if let Some(v) = geo::normalize(Some(c.bbox.0), true) {
                b = Some(b.map_or(v, |a| geo::union_pair(a, v)))
            }
        }
        let b = if let Some(mut b) = b {
            let a = usize::from(l.angle % 180 == 0);
            b[a] = b[a].min(l.bbox[a]);
            b[a + 2] = b[a + 2].max(l.bbox[a + 2]);
            Some(b)
        } else {
            geo::normalize(l.ink_bbox, true).or_else(|| geo::normalize(Some(l.bbox), true))
        };
        Some((geo::clip(b, size)?, start..end))
    }
    /// 固定共同的前后缀，在中间编辑段内沿用原有字形位置，包括空位与连字。
    fn patch(&self, old: &[Char], text: &str, changes: &mut HashMap<usize, String>) {
        let mut slots = old.iter().map(|c| c.text.clone()).collect::<Vec<_>>();
        let (mut a, mut b, mut rest) = (0, old.len(), text);
        while a < b
            && !slots[a].is_empty()
            && let Some(next) = rest.strip_prefix(&slots[a])
        {
            a += 1;
            rest = next;
        }
        while b > a
            && !slots[b - 1].is_empty()
            && let Some(next) = rest.strip_suffix(&slots[b - 1])
        {
            b -= 1;
            rest = next;
        }
        let new = rest.chars().collect::<Vec<_>>();
        let mut matches = if slots[a..b].iter().all(|t| t.chars().count() == 1) {
            let original = slots[a..b]
                .iter()
                .map(|s| s.chars().next().unwrap())
                .collect::<Vec<_>>();
            equal_blocks(&original, &new)
        } else {
            vec![]
        };
        matches.push((b - a, new.len(), 0));
        let (mut prev, mut start) = (a, 0);
        for (i, j, len) in matches {
            let end = i + a;
            let sub = &new[start..j];
            if end == prev {
                if !sub.is_empty() {
                    if prev > 0 {
                        slots[prev - 1].extend(sub)
                    } else {
                        slots[0].insert_str(0, &sub.iter().collect::<String>())
                    }
                }
            } else {
                for s in &mut slots[prev..end] {
                    s.clear()
                }
                if !sub.is_empty() {
                    let mut targets = (prev..end)
                        .filter(|&i| self.visible(&old[i]))
                        .collect::<Vec<_>>();
                    if targets.is_empty() {
                        targets.extend(prev..end)
                    }
                    for (k, &slot) in targets.iter().enumerate() {
                        if k >= sub.len() {
                            break;
                        }
                        if k + 1 == targets.len() {
                            slots[slot].extend(&sub[k..])
                        } else {
                            slots[slot].push(sub[k])
                        }
                    }
                }
            }
            prev = end + len;
            start = j + len;
        }
        for (c, text) in old.iter().zip(slots) {
            if c.text != text {
                changes.insert(c.char_idx, text);
            }
        }
    }
}
/// 匹配最长连续相等区间，长度相同取原文及新文中先出现者；不忽略高频标量。
pub(crate) fn equal_blocks(old: &[char], new: &[char]) -> Vec<(usize, usize, usize)> {
    let mut positions = HashMap::<char, Vec<usize>>::new();
    for (j, &c) in new.iter().enumerate() {
        positions.entry(c).or_default().push(j)
    }
    let mut pending = vec![(0, old.len(), 0, new.len())];
    let mut result = vec![];
    let mut last = HashMap::<usize, usize>::new();
    let mut current = HashMap::<usize, usize>::new();
    while let Some((lo, hi, start, end)) = pending.pop() {
        last.clear();
        let mut best = (0, 0, 0);
        for (i, &c) in old.iter().enumerate().take(hi).skip(lo) {
            current.clear();
            if let Some(js) = positions.get(&c) {
                for &j in &js[js.partition_point(|&v| v < start)..] {
                    if j >= end {
                        break;
                    }
                    let n = last.get(&j).copied().unwrap_or(0) + 1;
                    current.insert(j + 1, n);
                    if n > best.2 {
                        best = (i + 1 - n, j + 1 - n, n)
                    }
                }
            }
            std::mem::swap(&mut last, &mut current);
        }
        let (i, j, len) = best;
        if len == 0 {
            continue;
        }
        result.push(best);
        if lo < i && start < j {
            pending.push((lo, i, start, j))
        }
        if i + len < hi && j + len < end {
            pending.push((i + len, hi, j + len, end))
        }
    }
    result.sort_unstable();
    result
}
/// 根据原始序号同步行内和页面字符，未改字形继续共享字体引用。
fn write(chars: &mut [Char], changes: &HashMap<usize, String>) {
    for c in chars {
        if let Some(text) = changes.get(&c.char_idx) {
            c.text.clone_from(text)
        }
    }
}
impl Context<'_> {
    /// 每页至多调用一次，整个预测过程中候选编号连续，空响应与没有变化的响应不重建几何。
    pub(crate) fn apply(
        &mut self,
        lines: &mut [Item],
        chars: &mut [Char],
        g: &mut PdfPageTextGeometry,
        n: usize,
        size: Size,
        errors: &BTreeSet<usize>,
    ) -> Result<bool> {
        let e = Evidence {
            errors,
            tight: &g.tight_bboxes,
        };
        let mut targets = vec![];
        let mut candidates = vec![];
        for (i, l) in lines.iter().enumerate() {
            if let Some((bbox, range)) = e.target(l, size) {
                targets.push((i, range));
                candidates.push(UnicodeErrorLineCandidate {
                    candidate_id: self.next,
                    page_index: n,
                    bbox,
                    angle: l.angle,
                    text: l.text.clone(),
                });
                self.next += 1;
            }
        }
        if targets.is_empty() {
            return Ok(false);
        }
        let answers = (self.callback)(&candidates)?;
        let mut changes = HashMap::new();
        for ((i, range), candidate) in targets.into_iter().zip(candidates) {
            let Some(value) = answers.get(&candidate.candidate_id) else {
                continue;
            };
            let text = split_lines(value).collect::<Vec<_>>().join(" ");
            let text = text.trim_matches(ucd::is_space);
            let l = &mut lines[i];
            if text.is_empty() || text == l.text.trim_matches(ucd::is_space) {
                continue;
            }
            e.patch(&l.chars[range], text, &mut changes);
            write(&mut l.chars, &changes);
            l.text = text.to_owned();
            l.refresh_marker();
            l.paragraph_terminal = l.terminal();
        }
        if changes.is_empty() {
            return Ok(false);
        }
        write(chars, &changes);
        g.chars = chars.to_vec();
        Ok(true)
    }
}
