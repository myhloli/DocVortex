//! 将紧凑偏移还原到原始字符区间，消除重叠链接，保留跨行链接、公式和原生脚标边界。
use super::matching::{Hit, Part, Probe, Projection, Tag, sweep};
use super::*;
use Style::{Subscript as Sub, Superscript as Sup};
use docvortex_common::assets::unescape_html;
use docvortex_common::content::spans::{
    append_equation_span, append_hyperlink_span, append_text_span, extend_inline_spans,
    normalize_span_dicts,
};
use serde_json::Value;
use std::ops::Range;
#[derive(Clone)]
struct Interval {
    part: Part,
    source: i64,
}
#[derive(Default)]
pub(super) struct Intervals {
    styles: Vec<Interval>,
    links: Vec<Interval>,
    native: Vec<Part>,
    markers: Vec<Range<usize>>,
    formulas: Vec<Range<usize>>,
}
/// 对重叠样式取并集；同一位置的多个链接有不同目标时丢弃该处链接。
fn merge(hits: &[Hit], lines: &[Probe], links: bool) -> Vec<Interval> {
    let mut out = Vec::<Interval>::new();
    sweep(
        hits.iter().map(|h| h.part.start..h.part.end),
        |a, b, active| {
            let (source, tag) = if links {
                let mut at = i64::MAX;
                let mut target = None;
                for &i in active {
                    let Tag::Link(t) = &hits[i].part.tag else {
                        continue;
                    };
                    if t.is_empty() {
                        continue;
                    }
                    if target.is_some_and(|prev| prev != t) {
                        return;
                    }
                    target = Some(t);
                    at = at.min(lines[hits[i].line].source)
                }
                let Some(t) = target else { return };
                (at, Tag::Link(t.clone()))
            } else {
                let mut styles = vec![];
                for &i in active {
                    if let Tag::Styles(v) = &hits[i].part.tag {
                        styles.extend_from_slice(v)
                    }
                }
                styles.sort_unstable();
                styles.dedup();
                if styles.is_empty() {
                    return;
                }
                (0, Tag::Styles(styles))
            };
            if let Some(last) = out
                .last_mut()
                .filter(|v| v.part.end == a && v.source == source && v.part.tag == tag)
            {
                last.part.end = b
            } else {
                out.push(Interval {
                    part: Part {
                        start: a,
                        end: b,
                        tag,
                    },
                    source,
                })
            }
        },
    );
    out
}
/// 把同一连字的多个投影字符映射回同一个原字，并允许样式覆盖中间空白。
fn raw(p: &Projection, matches: Vec<Interval>, links: bool) -> Vec<Interval> {
    let mut out = vec![];
    for mut m in matches {
        let mut active: Option<(usize, usize)> = None;
        for i in m.part.start..m.part.end {
            let at = p.positions[i];
            if let Some((start, end)) = active {
                if !(links && p.gaps[i])
                    && (at <= end || p.raw[end..at].iter().copied().all(ucd::is_space))
                {
                    active = Some((start, end.max(at + 1)));
                    continue;
                }
                let mut v = m.clone();
                v.part.start = start;
                v.part.end = end;
                out.push(v);
            }
            active = Some((at, at + 1))
        }
        if let Some((a, b)) = active {
            m.part.start = a;
            m.part.end = b;
            out.push(m)
        }
    }
    out
}
/// 相邻来源行中同目标链接可跨非字词分隔符，公式标记始终截断链接。
fn joinable(raw: &[char], left: &Interval, right: &Interval, links: bool) -> bool {
    if left.part.tag != right.part.tag {
        return false;
    }
    let (end, start) = (left.part.end, right.part.start);
    if !links {
        return start <= end || raw[end..start].iter().copied().all(ucd::is_space);
    }
    if left.source.checked_add(1) != Some(right.source) || start < end {
        return false;
    }
    let gap = raw[end..start].iter().collect::<String>();
    !gap.contains("\\(")
        && !gap.contains("\\)")
        && !unescape_html(&gap)
            .chars()
            .any(|c| ucd::is_alpha(c) || ucd::is_numeric(c))
}
/// 稳定合并相同样式或链接的相邻原始区间。
fn coalesce(raw: &[char], mut intervals: Vec<Interval>, links: bool) -> Vec<Interval> {
    intervals.sort_by(|a, b| {
        (a.part.start, a.part.end, a.source, &a.part.tag).cmp(&(
            b.part.start,
            b.part.end,
            b.source,
            &b.part.tag,
        ))
    });
    let mut out = Vec::new();
    for x in intervals {
        if let Some(prev) = out.last_mut().filter(|p| joinable(raw, p, &x, links)) {
            prev.part.end = prev.part.end.max(x.part.end);
            prev.source = x.source;
        } else {
            out.push(x)
        }
    }
    out
}
/// 在 UTF-8 字节边界和标量索引之间建立一次偏移映射。
fn matches(raw: &str, pattern: &Regex) -> Vec<Range<usize>> {
    let mut at = 0;
    let mut offset = 0;
    pattern
        .find_iter(raw)
        .map(|m| {
            let start = offset + raw[at..m.start()].chars().count();
            at = m.end();
            offset = start + m.as_str().chars().count();
            start..offset
        })
        .collect()
}
/// 仅解析由原生分析器明确标记、无嵌套且首尾配对的脚标标签。
fn native(text: &str, raw: &[char]) -> Option<(Vec<Range<usize>>, Vec<Part>)> {
    static TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"</?(?:sup|sub)>").unwrap());
    let markers = matches(text, &TAG);
    let mut active = None;
    let mut styles = vec![];
    for m in &markers {
        let closing = raw[m.start + 1] == '/';
        let style = if raw[m.end - 2] == 'p' { Sup } else { Sub };
        if closing {
            let (prev, start) = active.take()?;
            if prev != style {
                return None;
            }
            if start < m.start {
                styles.push(Part {
                    start,
                    end: m.start,
                    tag: Tag::Styles(vec![style]),
                })
            }
        } else if active.replace((style, m.end)).is_some() {
            return None;
        }
    }
    (active.is_none() && !markers.is_empty()).then_some((markers, styles))
}
impl Intervals {
    /// 在任何样式写回前记录公式和原生标记边界。
    pub fn new(text: &str, p: &Projection, owns: bool) -> Self {
        static FORMULA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)\\\(.*?\\\)").unwrap());
        let (markers, native) = owns
            .then(|| native(text, &p.raw))
            .flatten()
            .unwrap_or_default();
        Self {
            markers,
            native,
            formulas: matches(text, &FORMULA),
            ..Default::default()
        }
    }
    /// 将当前证据叠加到已有区间，不改动原始内容。
    pub fn add(&mut self, p: &Projection, hits: &[Hit], lines: &[Probe], links: bool) {
        let mut values = raw(p, merge(hits, lines, links), links);
        if links {
            self.links = coalesce(&p.raw, values, true)
        } else {
            values.append(&mut self.styles);
            self.styles = coalesce(&p.raw, values, false)
        }
    }
    /// 从全部相关来源收集有效区间的分界点，诊断不因链接拆分。
    fn boundaries(&self, n: usize, links: bool) -> Vec<usize> {
        let mut points = vec![0, n];
        for p in self
            .styles
            .iter()
            .chain(self.links.iter().filter(|_| links))
            .map(|i| &i.part)
            .chain(&self.native)
        {
            points.extend([p.start, p.end])
        }
        for r in self.markers.iter().chain(&self.formulas) {
            points.extend([r.start, r.end])
        }
        points.retain(|&i| i <= n);
        points.sort_unstable();
        points.dedup();
        points
    }
    /// 原生脚标覆盖普通脚标，冲突角色互相抵消，其他样式保持协议顺序。
    fn at(&self, a: usize, b: usize) -> Vec<Style> {
        let mut styles = vec![];
        for v in &self.styles {
            if v.part.start <= a
                && v.part.end >= b
                && let Tag::Styles(s) = &v.part.tag
            {
                styles.extend_from_slice(s)
            }
        }
        if let Some(part) = self.native.iter().find(|p| p.start <= a && p.end >= b)
            && let Tag::Styles(s) = &part.tag
        {
            styles.retain(|v| !matches!(v, Sup | Sub));
            styles.extend_from_slice(s)
        }
        if styles.contains(&Sup) && styles.contains(&Sub) {
            styles.retain(|v| !matches!(v, Sup | Sub))
        }
        styles.sort_unstable();
        styles.dedup();
        styles
    }
    /// 排除行内公式与标签，报告最终可见字符上的上下标范围。
    pub fn effective(&self, p: &Projection) -> Vec<Part> {
        let mut out = vec![];
        for x in self.boundaries(p.raw.len(), false).windows(2) {
            let (a, b) = (x[0], x[1]);
            if self
                .markers
                .iter()
                .chain(&self.formulas)
                .any(|r| r.start <= a && b <= r.end)
            {
                continue;
            }
            let styles = self
                .at(a, b)
                .into_iter()
                .filter(|v| matches!(v, Sup | Sub))
                .collect::<Vec<_>>();
            if !styles.is_empty() {
                out.push(Interval {
                    source: 0,
                    part: Part {
                        start: a,
                        end: b,
                        tag: Tag::Styles(styles),
                    },
                })
            }
        }
        coalesce(&p.raw, out, false)
            .into_iter()
            .map(|x| x.part)
            .collect()
    }
    /// 构建规范文本、公式和链接跨度；链接不重复加下划线，普通文字首尾空格不继承强调。
    pub fn spans(&self, p: &Projection) -> Result<Vec<Value>> {
        let mut out = Vec::<Value>::new();
        for v in self.boundaries(p.raw.len(), true).windows(2) {
            let (a, b) = (v[0], v[1]);
            if self.markers.iter().any(|m| m.start <= a && b <= m.end) {
                continue;
            }
            if self.formulas.contains(&(a..b)) {
                append_equation_span(&mut out, &p.raw[a + 2..b - 2].iter().collect::<String>());
                continue;
            }
            let s = p.raw[a..b].iter().collect::<String>();
            let mut styles = self.at(a, b);
            if let Some(l) = self
                .links
                .iter()
                .find(|v| v.part.start <= a && v.part.end >= b)
                && let Tag::Link(url) = &l.part.tag
            {
                styles.retain(|&v| v != Style::Underline);
                let mut children = vec![];
                append_text_span(&mut children, &s, &styles);
                if let Some(existing) = out
                    .last_mut()
                    .filter(|v| v["type"] == "hyperlink" && v["url"] == *url)
                    .and_then(|v| v["content"].as_array_mut())
                {
                    extend_inline_spans(existing, children)
                } else {
                    append_hyperlink_span(&mut out, children, Some(url))
                }
            } else if !styles.is_empty() && !s.trim_matches(ucd::is_space).is_empty() {
                let i = s.len() - s.trim_start_matches(ucd::is_space).len();
                let j = s.trim_end_matches(ucd::is_space).len();
                append_text_span(&mut out, &s[..i], &[]);
                append_text_span(&mut out, &s[i..j], &styles);
                append_text_span(&mut out, &s[j..], &[]);
            } else {
                append_text_span(&mut out, &s, &styles)
            }
        }
        normalize_span_dicts(&out)
    }
}
impl Intervals {
    /// 读取分析内部已计算的原始样式和链接区间，保留最终冲突消解语义。
    pub fn initial(&mut self, b: &docvortex_schema::RawBlock, n: usize) {
        if let Some(values) = b.get("_inline_style_intervals").and_then(Value::as_array) {
            for v in values {
                if let Ok(r) = serde_json::from_value::<PdfTextStyleRange>(v.clone())
                    && r.start < r.end
                    && r.end <= n
                {
                    self.styles.push(Interval {
                        part: Part {
                            start: r.start,
                            end: r.end,
                            tag: Tag::Styles(r.styles),
                        },
                        source: 0,
                    })
                }
            }
        }
        if let Some(values) = b.get("_inline_link_intervals").and_then(Value::as_array) {
            for v in values {
                if let Ok(r) = serde_json::from_value::<PdfTextLinkRange>(v.clone())
                    && r.start < r.end
                    && r.end <= n
                {
                    self.links.push(Interval {
                        part: Part {
                            start: r.start,
                            end: r.end,
                            tag: Tag::Link(r.target),
                        },
                        source: v["source_index"].as_i64().unwrap_or(0),
                    })
                }
            }
        }
    }
}
