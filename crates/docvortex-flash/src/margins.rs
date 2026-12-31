//! 页边候选在各行自己的转正坐标系下比较，配对只使用前后两页的证据。
use super::*;
use docvortex_common::assets::folded_path;
use num_bigint::BigUint;
use unicode_normalization::UnicodeNormalization;
static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    let n = r"(?:\d{1,4}|[ivxlcdm]+|[〇零一二三四五六七八九十百两]+)";
    Regex::new(&format!(r"(?i)^\s*(?:page\s*)?[-–—·•]*\s*(?:第\s*)?({n})(?:\s*(?:/|of|共)\s*{n})?\s*页?\s*[-–—·•]*\s*$")).unwrap()
});
/// 从右向左求罗马数字，接受基线允许的非标准减法书写。
fn roman(v: &str) -> Option<BigUint> {
    let (mut total, mut prev) = (0i64, 0);
    for c in v.chars().rev().flat_map(char::to_uppercase) {
        let digit = match c {
            'I' => 1,
            'V' => 5,
            'X' => 10,
            'L' => 50,
            'C' => 100,
            'D' => 500,
            'M' => 1000,
            _ => return None,
        };
        total += if digit < prev { -digit } else { digit };
        prev = prev.max(digit);
    }
    (1..=4999)
        .contains(&total)
        .then(|| BigUint::from(total as u32))
}
/// 中文页码支持逐字数字与十、百进位，采用与整页文本相同的兼容归一化。
pub(crate) fn number(text: &str) -> Option<BigUint> {
    let norm = text.nfkc().collect::<String>();
    let c = NUMBER.captures(&norm)?;
    let v = c.get(1)?.as_str();
    if v.chars().all(ucd::is_decimal) {
        return Some(BigUint::from(
            v.chars()
                .fold(0u32, |n, c| n * 10 + ucd::decimal_value(c).unwrap_or(0)),
        ));
    }
    let mut digits = vec![];
    let (mut total, mut d) = (0u64, 0);
    for ch in v.chars() {
        if matches!(ch, '十' | '百') {
            total += d.max(1) * if ch == '十' { 10 } else { 100 };
            d = 0;
            continue;
        }
        d = match ch {
            '〇' | '零' => 0,
            '一' => 1,
            '两' | '二' => 2,
            '三' => 3,
            '四' => 4,
            '五' => 5,
            '六' => 6,
            '七' => 7,
            '八' => 8,
            '九' => 9,
            _ => return roman(v),
        };
        digits.push(d as u8)
    }
    if total > 0 {
        return Some((total + d).into());
    }
    (digits.len() <= 4300)
        .then(|| BigUint::from_radix_be(&digits, 10))
        .flatten()
}
/// 排除引用尾部、公式编号和层级数字，再把连续数字折叠为同一占位符。
pub(crate) fn normalized(text: &str) -> Vec<char> {
    static EXCLUDE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:(?:18|19|20)\d{2}\s*[;,.:]|(?i:arxiv)\s*:\s*\d|\d+\s*:\s*\d+\s*[–—-]\s*\d+|[（(﹙]\s*[A-Za-z]?\d+(?:[.\-]\d+)*\s*[)）﹚]$|\d+(?:\.\d+)+$)").unwrap()
    });
    if EXCLUDE.is_match(text.trim_matches(ucd::is_space)) {
        return vec![];
    }
    let mut digit = false;
    folded_path(&text.nfkc().collect::<String>())
        .chars()
        .filter_map(|c| {
            let prev = digit;
            digit = ucd::is_decimal(c);
            if digit {
                (!prev).then_some('#')
            } else {
                (!ucd::is_space(c)).then_some(c)
            }
        })
        .collect()
}
/// 短串要求全等，长串使用与修复回调相同的连续匹配块计算相似率。
pub(crate) fn similar(a: &[char], b: &[char]) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    if a.len().min(b.len()) < 8 {
        return false;
    }
    let m = repair::equal_blocks(a, b)
        .iter()
        .map(|t| t.2)
        .sum::<usize>();
    (2 * m) as f64 / (a.len() + b.len()) as f64 >= 0.92
}
struct Candidate<'a> {
    n: usize,
    i: usize,
    line: &'a Item,
    size: Size,
    b: Box4,
    y: f64,
    em: f64,
    region: &'static str,
    number: Option<BigUint>,
    text: Vec<char>,
}
impl<'a> Candidate<'a> {
    /// 按页边位置及字号预筛选，保留脚注区内足够靠下的重复文本。
    fn new(n: usize, i: usize, line: &'a Item, size: Size) -> Option<Self> {
        if !matches!(line.semantic_type.as_deref(), None | Some("page_footnote"))
            || line.caption_start
        {
            return None;
        }
        let b = line.local(size);
        let size = if matches!(line.angle, 90 | 270) {
            [size[1], size[0]]
        } else {
            size
        };
        let [w, h] = size;
        if w <= 0. || h <= 0. {
            return None;
        }
        let center = geo::center(b);
        let (x, y) = (center[0] / w, center[1] / h);
        if line.semantic_type.is_some() && y < 0.94 {
            return None;
        }
        let region = if y <= 0.15 {
            "header"
        } else if y >= 0.9 {
            "footer"
        } else if y <= 0.18 || y >= 0.82 || (x <= 0.15 || x >= 0.85) && (y <= 0.3 || y >= 0.7) {
            "side"
        } else {
            return None;
        };
        let em = line.height(b);
        if em > 0.06 * h {
            return None;
        }
        let b = [b[0] / w, b[1] / h, b[2] / w, b[3] / h];
        let number = number(&line.text);
        let text = normalized(&line.text);
        Some(Self {
            n,
            i,
            line,
            size,
            b,
            y,
            em: em / h,
            region,
            number,
            text,
        })
    }
    /// 横线另一侧存在对齐文本时，页边单独数字有可能是分子或分母。
    fn fraction(&self, lines: &[Item], size: Size, rules: &[PdfDrawingLine]) -> bool {
        let text = self.line.text.trim_matches(ucd::is_space);
        if text.is_empty() || !text.chars().all(ucd::is_decimal) {
            return false;
        }
        let angle = self.line.angle;
        let b = geo::rotate(self.line.ink(), size, angle);
        let em = self.line.height(b);
        for r in rules {
            let bar = geo::rotate(r.bbox, size, angle);
            let w = bar[2] - bar[0];
            if w < bar[3] - bar[1]
                || w > (6. * em).max(0.12 * self.size[0])
                || geo::axis_overlap(b, bar, 0, true) <= 0.
            {
                continue;
            }
            let y = geo::center(bar)[1];
            let gap = 0.0..=1.2 * em;
            let above = gap.contains(&(y - b[3]));
            if !above && !gap.contains(&(b[1] - y)) {
                continue;
            }
            if lines.iter().enumerate().any(|(i, l)| {
                if i == self.i || l.angle != angle || l.blank() {
                    return false;
                }
                let p = geo::rotate(l.ink(), size, angle);
                gap.contains(&if above { p[1] - y } else { y - p[3] })
                    && geo::axis_overlap(p, bar, 0, true) > 0.
            }) {
                return true;
            }
        }
        false
    }
    /// 确认同侧或奇偶页镜像位置。横竖版切换时页码只要求角度和相对字号一致。
    fn matches(&self, r: &Self, page: bool) -> bool {
        if self.line.angle != r.line.angle {
            return false;
        }
        let min = self.em.min(r.em);
        if min <= 0. {
            return false;
        }
        let ratio = self.em.max(r.em) / min;
        if page && (self.size[0] > self.size[1]) != (r.size[0] > r.size[1]) && ratio <= 1.5 {
            return true;
        }
        if self.region != r.region || (self.y - r.y).abs() > 0.025 || ratio > 1.35 {
            return false;
        }
        let (a, b) = (self.line, r.line);
        if a.font_coverage >= 0.75
            && b.font_coverage >= 0.75
            && a.font_signature.is_some()
            && b.font_signature.is_some()
            && a.font_signature != b.font_signature
        {
            return false;
        }
        let (x, y) = (geo::center(self.b)[0], geo::center(r.b)[0]);
        geo::axis_overlap(self.b, r.b, 0, true) >= 0.4
            || (x - y).abs() <= 0.08
            || (x + y - 1.).abs() <= 0.12
    }
}
/// 在只读视图中收集跨页角色，配对完成后由调用方一次写回，避免局部标记干扰判断。
pub(crate) fn classify(
    pages: &[(&[Item], Size, &[PdfDrawingLine])],
    raw: bool,
) -> Vec<(usize, usize, &'static str)> {
    if pages.len() < 2 {
        return vec![];
    }
    let mut cs = vec![];
    for (n, &(lines, size, rules)) in pages.iter().enumerate() {
        for (i, l) in lines.iter().enumerate() {
            if let Some(c) = Candidate::new(n, i, l, size)
                && (!raw
                    || c.y <= 0.08
                    || c.y >= 0.92
                    || c.number.is_some() && (c.y <= 0.15 || c.y >= 0.85))
                && !c.fraction(lines, size, rules)
            {
                cs.push(c)
            }
        }
    }
    let mut out = BTreeMap::new();
    for (i, l) in cs.iter().enumerate() {
        for r in &cs[i + 1..] {
            let d = r.n - l.n;
            if d > 2 {
                break;
            }
            if d == 0 {
                continue;
            }
            let role = match (&l.number, &r.number) {
                (Some(a), Some(b)) if a + d == *b && l.matches(r, true) => "page_number",
                (None, None)
                    if l.region != "side"
                        && r.region != "side"
                        && l.matches(r, false)
                        && similar(&l.text, &r.text) =>
                {
                    l.region
                }
                _ => continue,
            };
            out.insert((l.n, l.i), role);
            out.insert((r.n, r.i), role);
        }
    }
    out.into_iter().map(|((n, i), role)| (n, i, role)).collect()
}
/// 原页先做保守预分配，让重复页边内容避开表格和图形占用。
pub(crate) fn raw(sources: &mut [Source]) {
    let pages = sources
        .iter()
        .map(|s| (s.lines.as_slice(), s.size, s.drawings.as_slice()))
        .collect::<Vec<_>>();
    for (n, i, role) in classify(&pages, true) {
        sources[n].lines[i].semantic_type = Some(role.into())
    }
}
/// 检查横线以上是否至少有两页可互证的页眉文字。
fn supported(sources: &[Source], members: &[(usize, Box4)]) -> bool {
    let (mut found, mut cs) = (HashSet::new(), vec![]);
    for &(n, b) in members {
        let s = &sources[n];
        let y = geo::center(b)[1];
        for (i, l) in s.lines.iter().enumerate() {
            if l.angle != 0 || l.bbox[3] > y {
                continue;
            }
            if l.semantic_type.as_deref() == Some("header") {
                found.insert(n);
            } else if let Some(c) = Candidate::new(n, i, l, s.size)
                && c.region == "header"
            {
                cs.push(c)
            }
        }
        if found.len() >= 2 {
            return true;
        }
    }
    cs.iter().enumerate().any(|(i, l)| {
        cs[i + 1..]
            .iter()
            .take_while(|r| r.n <= l.n + 2)
            .any(|r| r.n > l.n && l.matches(r, false) && similar(&l.text, &r.text))
    })
}
/// 至少三页重复且具有真实页眉支撑的分隔线才从表格网格候选中剔除。
pub(crate) fn separators(sources: &[Source]) -> Vec<Vec<Box4>> {
    let mut out = vec![vec![]; sources.len()];
    if sources.len() < 3 {
        return out;
    }
    let mut groups = BTreeMap::<[i64; 3], Vec<(usize, Box4)>>::new();
    for (n, s) in sources.iter().enumerate() {
        let [w, h] = s.size;
        if w <= 0. || h <= 0. {
            continue;
        }
        let connected = std::cell::OnceCell::new();
        for line in &s.drawings {
            let b = line.bbox;
            let [x, y] = geo::center(b);
            let width = b[2] - b[0];
            if line.orientation != Orientation::Horizontal
                || y > 0.15 * h
                || width < 0.6 * w
                || connected
                    .get_or_init(|| regions::connected_headers(s))
                    .contains(&b)
            {
                continue;
            }
            let mut above = s.lines.iter().filter(|l| l.angle == 0 && l.bbox[3] <= y);
            let Some(head) = above.next().map(|l| l.bbox) else {
                continue;
            };
            if above.next().is_none()
                && head[2] - head[0] < 0.15 * width
                && (geo::center(head)[0] - x).abs() > 0.35 * width
            {
                continue;
            }
            let key = [
                (round(b[0] / w, 2) * 100.).round() as i64,
                (round(b[2] / w, 2) * 100.).round() as i64,
                (round(y / h, 3) * 1000.).round() as i64,
            ];
            groups.entry(key).or_default().push((n, b));
        }
    }
    for members in groups.into_values() {
        if members.iter().map(|v| v.0).collect::<HashSet<_>>().len() >= 3
            && supported(sources, &members)
        {
            for (n, b) in members {
                if !out[n].contains(&b) {
                    out[n].push(b)
                }
            }
        }
    }
    for boxes in &mut out {
        boxes.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
    }
    out
}
