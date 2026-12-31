//! 在同一图层、模板及文字方向内聚合片段。原始框只能补充证据，不能跨越保护区。
use super::{geometry::*, text::Line};
use docvortex_common::{assets::escape_html, content::spans::text_spans};
use docvortex_core::median;
use docvortex_schema::InlineStyle;
use regex::Regex;
use serde_json::Value;
use std::{collections::HashMap, sync::LazyLock};
use unicode_bidi::{BidiClass::*, bidi_class};
pub(crate) static LIST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:[•●▪◆]|[-*]\s|\d+[.)、]\s*|[一二三四五六七八九十]+[、）]|(?P<article>第[零〇一二三四五六七八九十百千万两\d]+条))").unwrap()
});
#[derive(Clone, Copy)]
struct Metric {
    base: f64,
    b: BBox,
}

/// 按原始角度把三角分量舍入到十二位。预存负正弦，保持先取负后乘坐标的运算顺序。
fn coefficients(angle: i32) -> [f64; 3] {
    let [a, b, ..] = rotate(f64::from(angle));
    let c = format!("{a:.12}").parse().unwrap();
    let s: f64 = format!("{b:.12}").parse().unwrap();
    [c, s, -s]
}
/// 只缓存一周内的整数角。其余角度直接计算，避免取模改变正交角的零符号。
fn rotation(angle: i32) -> [f64; 3] {
    static TABLE: LazyLock<[[f64; 3]; 360]> =
        LazyLock::new(|| std::array::from_fn(|i| coefficients(i as i32)));
    TABLE
        .get(angle as usize)
        .copied()
        .unwrap_or_else(|| coefficients(angle))
}
/// 把右向、倒置和竖排文字投影至同一阅读轴。
pub(crate) fn upright([x, y, r, b]: BBox, angle: i32) -> BBox {
    let [c, s, neg_s] = rotation(angle);
    [[x, y], [x, b], [r, y], [r, b]]
        .map(|[x, y]| [c * x + s * y, neg_s * x + c * y])
        .into_iter()
        .map(|[x, y]| [x, y, x, y])
        .reduce(union_pair)
        .unwrap()
}
impl Line {
    /// 采用实际字形原点的中位基线，避免上下标改变整行位置。
    pub fn baseline(&self) -> f64 {
        let [c, _, neg_s] = rotation(self.angle);
        if self.origins.is_empty() {
            return center(upright(self.bbox, self.angle))[1];
        }
        median(
            self.origins
                .iter()
                .map(|&[x, y]| neg_s * x + c * y)
                .collect(),
        )
    }
    /// 投影的基线与文字框由当前行所有字形决定。
    fn metric(&self) -> Metric {
        Metric {
            base: self.baseline(),
            b: upright(self.bbox, self.angle),
        }
    }
    /// 仅允许方向、图层、模板一致的片段共享排序证据。
    pub fn same_scope(&self, l: &Line) -> bool {
        (self.angle, &self.layer, self.template) == (l.angle, &l.layer, l.template)
    }
    /// 原生片段分开输出，保留原样式边界。
    pub fn spans(&self) -> Vec<Value> {
        self.runs
            .iter()
            .flat_map(|(s, t)| text_spans(s, t))
            .collect()
    }
    /// 单元格使用安全 HTML，仅 OFD 字体可产生的粗体与斜体参与包裹。
    pub fn html(&self) -> String {
        self.runs
            .iter()
            .map(|(s, t)| {
                let mut x = escape_html(s, false);
                if t.contains(&InlineStyle::Bold) {
                    x = format!("<strong>{x}</strong>")
                }
                if t.contains(&InlineStyle::Italic) {
                    x = format!("<em>{x}</em>")
                }
                x
            })
            .collect()
    }
    /// 数字间不加空格，两个 ASCII 词片段有真实词隙时才补空格。
    fn separate(&self, r: &Line) -> bool {
        let (Some(a), Some(b)) = (self.text.chars().next_back(), r.text.chars().next()) else {
            return false;
        };
        if !a.is_ascii_alphanumeric()
            || !b.is_ascii_alphanumeric()
            || a.is_ascii_digit() && b.is_ascii_digit()
        {
            return false;
        }
        let p = upright(self.last, self.angle);
        let q = upright(r.first, r.angle);
        let width = ((p[2] - p[0]) + (q[2] - q[0])) / 2.;
        q[0] - p[2] >= 0.2 * self.size.min(r.size).max(width).max(0.5)
    }
    /// 同一 XML 容器内两段源区间可以采用相反的写入次序，但不能间隔或交叠。
    fn adjacent(&self, r: &Line) -> Option<[usize; 3]> {
        let [a, l0, l1] = self.interval?;
        let [b, r0, r1] = r.interval?;
        (a == b && (l1 + 1 == r0 || r1 + 1 == l0)).then_some([a, l0.min(r0), l1.max(r1)])
    }
    /// 合并视觉片段，保留首尾字形及每个局部样式，来源不连续时清除源序证据。
    fn join(&mut self, r: &Line) {
        if self.separate(r) {
            self.text.push(' ');
            self.runs.push((" ".into(), vec![]));
        }
        self.text.push_str(&r.text);
        self.bbox = union_pair(self.bbox, r.bbox);
        self.origins.extend_from_slice(&r.origins);
        self.last = r.last;
        self.order = self.order.min(r.order);
        self.runs.extend_from_slice(&r.runs);
        self.source = self.source.zip(r.source).map(|(a, b)| union_pair(a, b));
        self.interval = self.adjacent(r);
    }
}

struct Rows<'a> {
    lines: &'a [Line],
    metrics: Vec<Metric>,
    rows: Vec<Vec<usize>>,
}
impl<'a> Rows<'a> {
    /// 每行以首个片段的基线为准，避免连续的小偏差串到下一行。
    fn new(lines: &'a [Line]) -> Self {
        let metrics: Vec<_> = lines.iter().map(Line::metric).collect();
        let mut indices = (0..lines.len()).collect::<Vec<_>>();
        let scope = |i: usize| {
            let l = &lines[i];
            (l.angle, &l.layer, l.template.filter(|&v| v != 0))
        };
        indices.sort_by(|&a, &b| {
            scope(a).cmp(&scope(b)).then_with(|| {
                metrics[a]
                    .base
                    .partial_cmp(&metrics[b].base)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        });
        let mut rows: Vec<Vec<usize>> = vec![];
        for i in indices {
            let l = &lines[i];
            if let Some(row) = rows.last_mut()
                && let k = row[0]
                && l.same_scope(&lines[k])
                && (metrics[i].base - metrics[k].base).abs() <= 0.2 * l.size.min(lines[k].size)
            {
                row.push(i)
            } else {
                rows.push(vec![i])
            }
        }
        for row in &mut rows {
            row.sort_by(|&a, &b| {
                metrics[a].b[0]
                    .partial_cmp(&metrics[b].b[0])
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then(lines[a].order.cmp(&lines[b].order))
            });
        }
        Self {
            lines,
            metrics,
            rows,
        }
    }
    /// 只检查受限邻域，复杂行不额外猜测布局。
    fn neighbors(&self, i: usize) -> Option<(&[usize], &[usize])> {
        let prev = if i > 0 {
            self.rows[i - 1].as_slice()
        } else {
            &[]
        };
        let next = self.rows.get(i + 1).map_or(&[][..], Vec::as_slice);
        (self.rows[i].len().max(prev.len()).max(next.len()) <= 64).then_some((prev, next))
    }
}
/// 沿阅读方向拼接相邻且字号接近的同基线片段。用于普通正文和单元格。
pub(crate) fn same_baseline(lines: &[Line]) -> Vec<Line> {
    let rows = Rows::new(lines);
    let mut out = Vec::<Line>::new();
    for row in rows.rows {
        let start = out.len();
        for i in row {
            let l = &lines[i];
            if out.len() > start
                && let Some(previous) = out.last_mut()
            {
                let a = upright(previous.bbox, l.angle);
                let size = previous.size.min(l.size);
                let gap = rows.metrics[i].b[0] - a[2];
                if size > 0.
                    && previous.size.max(l.size) <= 1.35 * size
                    && (-0.25 * size..=0.8 * size).contains(&gap)
                {
                    previous.join(l);
                    continue;
                }
            }
            out.push(l.clone());
        }
    }
    out
}

struct Pair {
    size: f64,
    base: f64,
    l: BBox,
    r: BBox,
}
impl Pair {
    /// 确认真实字形有间隔，但原始文本区连续或有界重叠。
    fn new(left: &Line, right: &Line, metric: Metric) -> Option<Self> {
        if left.angle % 90 != 0 {
            return None;
        }
        let a = upright(left.source?, left.angle);
        let b = upright(right.source?, right.angle);
        let size = left.size.min(right.size);
        if size <= 0. || left.size.max(right.size) > 1.35 * size {
            return None;
        }
        let Metric { base, b: l } = left.metric();
        let r = metric.b;
        let gap = r[0] - l[2];
        if (base - metric.base).abs() > 0.2 * size || gap <= 0.8 * size {
            return None;
        }
        let source_gap = b[0] - a[2];
        if source_gap < 0. {
            if gap > 2. * size {
                return None;
            }
        } else if source_gap > 0.8 * size || a[2] - l[2] > size || r[0] - b[0] > size {
            return None;
        }
        Some(Self { size, base, l, r })
    }
    /// 上下相邻行能同时支持左右独立栏时，不能依靠来源邻接重新合并两栏。
    fn separate(
        &self,
        rows: &Rows<'_>,
        line: &Line,
        neighbor: &[usize],
        excluded: &[bool],
        after: bool,
    ) -> bool {
        let (mut left, mut right) = (false, false);
        for &i in neighbor {
            let m = rows.metrics[i];
            let d = if after {
                m.base - self.base
            } else {
                self.base - m.base
            };
            if excluded[i]
                || !line.same_scope(&rows.lines[i])
                || !(0.5 * self.size..=3. * self.size).contains(&d)
            {
                continue;
            }
            if m.b[0] <= self.l[2] && m.b[2] >= self.r[0] {
                return false;
            }
            left |= m.b[0] < self.l[2] && m.b[2] <= self.r[0];
            right |= m.b[0] >= self.l[2] && m.b[2] > self.r[0];
        }
        left && right
    }
    /// 需要字号接近、同时覆盖左右片段的后继正文支持，才跨字形大间隙合并。
    fn continued(
        &self,
        rows: &Rows<'_>,
        line: &Line,
        following: &[usize],
        excluded: &[bool],
        barriers: &[BBox],
    ) -> bool {
        let s = self.size;
        following.iter().any(|&i| {
            let other = &rows.lines[i];
            let m = rows.metrics[i];
            if excluded[i]
                || !line.same_scope(other)
                || s.max(other.size) > 1.25 * s.min(other.size)
                || !(0.5 * s..=3. * s).contains(&(m.base - self.base))
                || !(-2.5 * s..=0.8 * s).contains(&(m.b[0] - self.l[0]))
                || m.b[0] > self.l[2]
                || m.b[2] < self.r[0]
                || other.text.trim().chars().count() <= 4
                || LIST.is_match(&other.text)
            {
                return false;
            }
            let region = union_pair(union_pair(self.l, self.r), m.b);
            !barriers.iter().any(|&b| intersect(region, b).is_some())
        })
    }
}
/// 同一页面按角度缓存投影后的排序屏障。
#[derive(Default)]
struct Barriers(HashMap<i32, Vec<BBox>>);
impl Barriers {
    /// 表格、图像、标题和页边辅助项都不能被跨越。
    fn for_angle(&mut self, all: &[BBox], angle: i32) -> &[BBox] {
        self.0
            .entry(angle)
            .or_insert_with(|| all.iter().map(|&b| upright(b, angle)).collect())
    }
}
/// 对来源框有连续证据的片段追加局部合行，邻行证据仍使用合并前的原始样本。
pub(crate) fn source_adjacent(
    lines: Vec<Line>,
    excluded: Vec<bool>,
    barriers: &[BBox],
) -> (Vec<Line>, Vec<bool>) {
    if lines
        .iter()
        .zip(&excluded)
        .filter(|(l, x)| l.source.is_some() && !**x)
        .take(2)
        .count()
        < 2
    {
        return (lines, excluded);
    }
    let rows = Rows::new(&lines);
    let mut cache = Barriers::default();
    let mut replacements: HashMap<usize, Line> = HashMap::new();
    let mut consumed = vec![false; lines.len()];
    for (index, row) in rows.rows.iter().enumerate() {
        let Some((prev, next)) = rows.neighbors(index) else {
            continue;
        };
        let mut anchor: Option<usize> = None;
        for &i in row {
            let right = &lines[i];
            if let Some(id) = anchor
                && !excluded[i]
                && !excluded[id]
            {
                let left = replacements.get(&id).unwrap_or(&lines[id]);
                if let Some(pair) = Pair::new(left, right, rows.metrics[i])
                    && !pair.separate(&rows, left, prev, &excluded, false)
                    && pair.continued(
                        &rows,
                        left,
                        next,
                        &excluded,
                        cache.for_angle(barriers, right.angle),
                    )
                {
                    replacements
                        .entry(id)
                        .or_insert_with(|| lines[id].clone())
                        .join(right);
                    consumed[i] = true;
                    continue;
                }
            }
            anchor = Some(i)
        }
    }
    lines
        .into_iter()
        .zip(excluded)
        .enumerate()
        .filter_map(|(i, (l, b))| (!consumed[i]).then(|| (replacements.remove(&i).unwrap_or(l), b)))
        .unzip()
}
/// 并列重排仅适用于明确的从左到右文字，排除双向控制符。
fn ltr(text: &str) -> bool {
    let mut l = false;
    for c in text.chars() {
        match bidi_class(c) {
            L => l = true,
            R | AL | AN | RLE | RLO | RLI | LRE | LRO | LRI | FSI | PDI | PDF => return false,
            _ => {}
        }
    }
    l
}
impl Rows<'_> {
    /// 仅识别已有两行跨区上下文且无其他栏或图形穿过的双片段并列行。
    fn parallel(&self, ids: [usize; 4], barriers: &[BBox]) -> bool {
        let [i, j, k, m] = ids;
        let [left, right, before, previous] = ids.map(|id| &self.lines[id]);
        if left.angle % 90 != 0
            || left.adjacent(right).is_none()
            || ![right, before, previous].iter().all(|l| left.same_scope(l))
        {
            return false;
        }
        let (Some(a), Some(b)) = (left.source, right.source) else {
            return false;
        };
        let sizes = ids.map(|n| self.lines[n].size);
        let size = sizes.into_iter().reduce(f64::min).unwrap();
        if size <= 0.
            || sizes.iter().any(|&v| v > 1.35 * size)
            || !ltr(&left.text)
            || !ltr(&right.text)
        {
            return false;
        }
        let Metric { base, b: l } = self.metrics[i];
        let r = self.metrics[j].b;
        if (base - self.metrics[j].base).abs() > 0.2 * size
            || r[0] - l[2] <= 2. * size
            || upright(b, left.angle)[0] < upright(a, left.angle)[2]
            || !(0.5 * size..=4. * size).contains(&(base - self.metrics[m].base))
            || !(0.5 * size..=3. * size).contains(&(self.metrics[m].base - self.metrics[k].base))
        {
            return false;
        }
        let covers = |b: BBox| b[0] <= l[2] && b[2] >= r[0];
        if !covers(self.metrics[k].b) || !covers(self.metrics[m].b) {
            return false;
        }
        let region = ids
            .map(|n| self.metrics[n].b)
            .into_iter()
            .reduce(union_pair)
            .unwrap();
        if barriers.iter().any(|&b| intersect(region, b).is_some()) {
            return false;
        }
        for (n, line) in self.lines.iter().enumerate() {
            if ids.contains(&n) {
                continue;
            }
            let metric = if line.angle == left.angle {
                self.metrics[n]
            } else {
                let b = upright(line.bbox, left.angle);
                Metric {
                    base: center(b)[1],
                    b,
                }
            };
            let b = metric.b;
            if intersect(region, b).is_some()
                || (0.5 * size..=4. * size).contains(&(metric.base - base))
                    && !covers(b)
                    && [l, r].iter().any(|v| b[2].min(v[2]) > b[0].max(v[0]))
            {
                return false;
            }
        }
        true
    }
}
#[derive(Default)]
pub(crate) struct Groups {
    pub inline: Vec<Vec<usize>>,
    pub parallel: Vec<[usize; 2]>,
}
/// 从同一批不可变原始行提取行内重排和并列行组，保留原始下标供后处理使用。
pub(crate) fn groups(lines: &[Line], excluded: &[bool], barriers: &[BBox]) -> Groups {
    let mut out = Groups::default();
    if lines
        .iter()
        .zip(excluded)
        .filter(|(l, x)| l.interval.is_some() && !**x)
        .take(2)
        .count()
        < 2
    {
        return out;
    }
    let rows = Rows::new(lines);
    let mut cache = Barriers::default();
    for (index, row) in rows.rows.iter().enumerate() {
        let Some((prev, next)) = rows.neighbors(index) else {
            continue;
        };
        let angle = lines[row[0]].angle;
        let barriers = cache.for_angle(barriers, angle);
        if let [i, j] = row[..]
            && index >= 2
            && let [k] = rows.rows[index - 2][..]
            && let [m] = prev[..]
            && [i, j, k, m].iter().all(|&n| !excluded[n])
            && rows.parallel([i, j, k, m], barriers)
        {
            out.parallel.push([i, j])
        }
        let mut chain: Vec<usize> = vec![];
        for &i in row {
            if let Some(&j) = chain.last()
                && !excluded[j]
                && !excluded[i]
                && lines[j].adjacent(&lines[i]).is_some()
                && let Some(p) = Pair::new(&lines[j], &lines[i], rows.metrics[i])
                && p.r[0] - p.l[2] <= 2. * p.size
                && !p.separate(&rows, &lines[j], prev, excluded, false)
                && !p.separate(&rows, &lines[j], next, excluded, true)
                && !barriers
                    .iter()
                    .any(|&b| intersect(union_pair(p.l, p.r), b).is_some())
            {
                chain.push(i);
                continue;
            }
            if chain.len() > 1 {
                out.inline.push(chain)
            }
            chain = vec![i]
        }
        if chain.len() > 1 {
            out.inline.push(chain)
        }
    }
    out
}
