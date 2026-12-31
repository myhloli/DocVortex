//! 统一处理整行、公式间隙、跨行断词和短片段的回写匹配。原页字形、紧凑文字和原文索引各自独立。
use super::*;
use docvortex_common::content::text::is_hyphen_at_line_end;
use docvortex_core::text_projection::{project_tokens, visible_tokens};
use indexmap::IndexMap;
use std::{collections::BTreeSet, ops::Range};
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum Tag {
    Styles(Vec<Style>),
    Link(String),
}
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Part {
    pub start: usize,
    pub end: usize,
    pub tag: Tag,
}
#[derive(Clone)]
pub(super) struct Probe<'a> {
    pub bbox: Box4,
    pub source: i64,
    pub text: &'a str,
    pub ranges: Vec<Part>,
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Kind {
    Dehyphenated,
    Exact,
    Formula,
    Fragment,
}
#[derive(Clone, Debug)]
pub(super) struct Hit {
    pub part: Part,
    pub line: usize,
    pub offset: usize,
    pub kind: Kind,
}
pub(super) struct Projection {
    pub raw: Vec<char>,
    pub text: Vec<char>,
    pub positions: Vec<usize>,
    pub gaps: Vec<bool>,
}
impl Projection {
    /// 每一块只生成一次正文投影，所有证据复用展开连字和跳过公式后的索引。
    pub fn new(text: &str) -> Self {
        let tokens = visible_tokens(text);
        let mut forms = HashMap::new();
        for &(_, ch, _) in &tokens {
            forms
                .entry(ch)
                .or_insert_with(|| normalize(&ch.to_string()));
        }
        let mut out = Self {
            raw: text.chars().collect(),
            text: vec![],
            positions: vec![],
            gaps: vec![],
        };
        for (ch, start, _, gap) in project_tokens(&tokens, &forms) {
            out.positions.push(start);
            out.text.push(ch);
            out.gaps.push(gap)
        }
        out
    }
    /// 查找所有可重叠的候选位置，空目标不产生片段候选。
    pub(super) fn occurrences<'a>(
        &'a self,
        needle: &'a [char],
        cursor: usize,
    ) -> impl Iterator<Item = usize> + 'a {
        self.text
            .get(cursor..)
            .unwrap_or_default()
            .windows(needle.len().max(1))
            .enumerate()
            .filter_map(move |(i, s)| (s == needle).then_some(i + cursor))
    }
    /// 紧凑正文中有公式时，只在真实公式边界消费任意正长度的源片段。
    fn formula(&self, source: &[char], cursor: usize) -> Option<(usize, Vec<Option<usize>>)> {
        if source.is_empty() || !self.gaps.get(cursor..)?.contains(&true) {
            return None;
        }
        for start in cursor..self.text.len() {
            if !self.gaps[start] && self.text[start] != source[0] {
                continue;
            }
            let mut states = IndexMap::from([(0_usize, Vec::new())]);
            for i in start..self.text.len() {
                let mut next = IndexMap::new();
                let value = self.text[i];
                for (j, mapping) in states {
                    let candidates = if self.gaps[i] {
                        j + 1..source.len()
                    } else {
                        j..(j + 1).min(source.len())
                    };
                    for k in candidates {
                        if source[k] != value || next.contains_key(&(k + 1)) {
                            continue;
                        }
                        let mut m = mapping.clone();
                        m.resize(k, None);
                        m.push(Some(i));
                        if k + 1 == source.len() {
                            return Some((i + 1, m));
                        }
                        next.insert(k + 1, m);
                    }
                }
                if next.is_empty() {
                    break;
                }
                states = next
            }
        }
        None
    }
    /// 断词必须来自相邻来源行，且去连字符后能唯一衔接下一行小写开头。
    pub(super) fn dehyphenate(
        &self,
        line: &Probe,
        next: Option<&Probe>,
        source: &[char],
        cursor: usize,
    ) -> Option<(usize, Vec<Option<usize>>)> {
        let next = next?;
        let first = next.text.chars().next()?;
        if line.source.checked_add(1) != Some(next.source)
            || !ucd::is_lower(first)
            || !is_hyphen_at_line_end(line.text)
        {
            return None;
        }
        if line.ranges.iter().any(|r| matches!(r.tag, Tag::Link(_)))
            && !line.ranges.iter().any(|r| {
                r.start < r.end
                    && r.end == source.len()
                    && next
                        .ranges
                        .iter()
                        .any(|s| s.start == 0 && s.end > 0 && s.tag == r.tag)
            })
        {
            return None;
        }
        let cut = source.len().checked_sub(1)?;
        let mut at = self
            .occurrences(&source[..cut], cursor)
            .filter(|&i| self.text.get(i + cut) == Some(&first));
        let i = at.next()?;
        if at.next().is_some() {
            return None;
        }
        let mut m = (i..i + cut).map(Some).collect::<Vec<_>>();
        m.push(None);
        Some((i + cut, m))
    }
    /// 回退片段最多各取十二个字符消歧，歧义时保留原文不添加样式或链接。
    fn fragment(&self, source: &[char], part: &Part, cursor: usize) -> Option<usize> {
        let (a, b) = (part.start, part.end);
        let target = source.get(a..b)?;
        let left = &source[a.saturating_sub(12)..a];
        let right = &source[b..source.len().min(b.saturating_add(12))];
        let geometric = matches!(&part.tag,Tag::Styles(s)if s.iter().any(|x|matches!(x,Style::Underline|Style::Strikethrough)));
        let mut best = None;
        let mut ties = 0;
        let mut n = 0;
        for i in self.occurrences(target, cursor) {
            let e = i + target.len();
            let score = usize::from(!left.is_empty() && self.text[..i].ends_with(left))
                + usize::from(!right.is_empty() && self.text[e..].starts_with(right));
            n += 1;
            if best.is_none_or(|(s, _)| score > s) {
                best = Some((score, i));
                ties = 1
            } else if best.is_some_and(|(s, _)| s == score) {
                ties += 1
            }
        }
        let (score, pos) = best?;
        if n == 1 && (geometric || matches!(part.tag, Tag::Link(_)) || target.len() >= 3) {
            return Some(pos);
        }
        let need = usize::from(!left.is_empty()) + usize::from(!right.is_empty());
        (ties == 1 && score > 0 && (geometric || score == need)).then_some(pos)
    }
    /// 批次模式按行前进，脚标独立复核模式要求唯一整行，片段每次从块首尝试。
    pub fn find(&self, lines: &[Probe], independent: bool) -> Vec<Hit> {
        let mut out = vec![];
        let mut cursor = 0;
        for (i, line) in lines.iter().enumerate() {
            if independent {
                cursor = 0
            }
            let source = line.text.chars().collect::<Vec<_>>();
            let mut exact = self.occurrences(&source, cursor);
            if let Some(at) = exact.next()
                && (!independent || exact.next().is_none())
            {
                for p in &line.ranges {
                    if p.start >= p.end || p.end > source.len() {
                        continue;
                    }
                    out.push(Hit {
                        part: Part {
                            start: at + p.start,
                            end: at + p.end,
                            tag: p.tag.clone(),
                        },
                        line: i,
                        offset: p.start,
                        kind: Kind::Exact,
                    });
                }
                cursor = at + source.len();
                continue;
            }
            let mapped = self
                .formula(&source, cursor)
                .map(|m| (m, Kind::Formula))
                .or_else(|| {
                    self.dehyphenate(line, lines.get(i + 1), &source, cursor)
                        .map(|m| (m, Kind::Dehyphenated))
                });
            if let Some(((end, mapping), kind)) = mapped {
                for p in &line.ranges {
                    let mut k = p.start;
                    let limit = p.end.min(mapping.len());
                    while k < limit {
                        let Some(begin) = mapping[k] else {
                            k += 1;
                            continue;
                        };
                        let offset = k;
                        k += 1;
                        while k < limit && mapping[k] == Some(begin + (k - offset)) {
                            k += 1
                        }
                        out.push(Hit {
                            part: Part {
                                start: begin,
                                end: begin + (k - offset),
                                tag: p.tag.clone(),
                            },
                            line: i,
                            offset,
                            kind,
                        })
                    }
                }
                cursor = end;
                continue;
            }
            for p in &line.ranges {
                if let Some(start) = self.fragment(&source, p, cursor) {
                    let end = start + (p.end - p.start);
                    out.push(Hit {
                        part: Part {
                            start,
                            end,
                            tag: p.tag.clone(),
                        },
                        line: i,
                        offset: p.start,
                        kind: Kind::Fragment,
                    });
                    if !independent {
                        cursor = end
                    }
                }
            }
        }
        out
    }
}
/// 扫描半开区间的变更点，重合部分只处理一次，避免逐字符遍历所有候选。
pub(super) fn sweep(
    ranges: impl Iterator<Item = Range<usize>>,
    mut visit: impl FnMut(usize, usize, &BTreeSet<usize>),
) {
    let mut events = BTreeMap::<usize, Vec<(usize, bool)>>::new();
    for (i, r) in ranges.enumerate() {
        if r.is_empty() {
            continue;
        }
        events.entry(r.start).or_default().push((i, true));
        events.entry(r.end).or_default().push((i, false));
    }
    let mut active = BTreeSet::new();
    let mut prev = 0;
    for (pos, updates) in events {
        if prev < pos && !active.is_empty() {
            visit(prev, pos, &active)
        }
        for (i, add) in updates {
            if add {
                active.insert(i);
            } else {
                active.remove(&i);
            }
        }
        prev = pos;
    }
}
/// 脚标整行优先于弱片段，发生相反角色的重叠时仅空出冲突段。
pub(super) fn resolve(hits: Vec<Hit>, lines: &[Probe]) -> Vec<Hit> {
    let mut unique = IndexMap::new();
    for h in hits {
        if h.part.start >= h.part.end {
            continue;
        }
        let l = &lines[h.line];
        let key = (
            l.source,
            l.bbox.map(|x| if x == 0. { 0 } else { x.to_bits() }),
            l.text,
            h.offset,
            h.part.clone(),
        );
        unique
            .entry(key)
            .and_modify(|old: &mut Hit| {
                if old.kind == Kind::Fragment && h.kind != Kind::Fragment {
                    *old = h.clone()
                }
            })
            .or_insert(h);
    }
    let v = unique.into_values().collect::<Vec<_>>();
    let mut keep = vec![Vec::<Range<usize>>::new(); v.len()];
    sweep(
        v.iter().map(|h| h.part.start..h.part.end),
        |a, b, active| {
            let exact = active.iter().any(|&i| v[i].kind != Kind::Fragment);
            let eligible = active
                .iter()
                .copied()
                .filter(|&i| !exact || v[i].kind != Kind::Fragment);
            let roles = eligible
                .clone()
                .filter_map(|i| match &v[i].part.tag {
                    Tag::Styles(s) => s.first(),
                    _ => None,
                })
                .collect::<HashSet<_>>();
            if roles.len() != 1 {
                return;
            }
            for i in eligible {
                if let Some(last) = keep[i].last_mut().filter(|r| r.end == a) {
                    last.end = b
                } else {
                    keep[i].push(a..b)
                }
            }
        },
    );
    let mut out = vec![];
    for (h, segments) in v.into_iter().zip(keep) {
        for seg in segments {
            out.push(Hit {
                part: Part {
                    start: seg.start,
                    end: seg.end,
                    tag: h.part.tag.clone(),
                },
                offset: h.offset + (seg.start - h.part.start),
                ..h
            })
        }
    }
    out.sort_by(|l, r| {
        let a = &lines[l.line];
        let b = &lines[r.line];
        (
            l.part.start,
            l.part.end,
            a.source,
            a.bbox,
            a.text,
            l.offset,
            &l.part.tag,
            l.kind,
        )
            .partial_cmp(&(
                r.part.start,
                r.part.end,
                b.source,
                b.bbox,
                b.text,
                r.offset,
                &r.part.tag,
                r.kind,
            ))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    out
}
