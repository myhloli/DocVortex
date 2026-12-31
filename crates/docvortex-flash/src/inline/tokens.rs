//! 以字形实测和原始脚标分类为种子识别数字引用、数学基字符、连续脚标及其标点。
use super::*;
use ScriptRole::{Body, Sub, Sup};
use docvortex_core::median;
use std::ops::Range;
#[derive(Clone, Copy)]
pub(crate) struct Cell<'a> {
    pub text: &'a str,
    pub b: Option<Box4>,
    pub origin: Option<f64>,
    pub h: f64,
    pub id: bool,
    pub space: bool,
    pub alnum: bool,
}
/// 排除东亚文字后用 UCD 名称及通用类别确认单个数学标识符。
fn identifier(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(c) = chars.next() else { return false };
    if chars.next().is_some() {
        return false;
    }
    if c.is_ascii() {
        return c.is_ascii_alphanumeric();
    }
    if matches!(c as u32,13312..=19903|19968..=40959|63744..=64255|12352..=12543|44032..=55215) {
        return false;
    }
    matches!(c, '０'..='９')
        || "∆ΔσΣφΦμµΩΩλγδρβα".contains(c)
        || matches!(ucd::category(c), "Lu" | "Ll" | "Lm")
        || ucd::has_math_name(c)
}
impl<'a> Cell<'a> {
    /// 用当前行的转正侧表预取高度、原点与字符属性。
    pub fn new(c: &'a Char, g: &PdfPageTextGeometry) -> Self {
        let b = g.tight_bboxes.get(&c.char_idx).copied();
        let text = c.text.as_str();
        Self {
            text,
            b,
            origin: g.origins.get(&c.char_idx).map(|p| p[1]),
            h: b.map_or(0., |b| (b[3] - b[1]).max(0.)),
            id: identifier(text),
            space: !text.is_empty() && text.chars().all(ucd::is_space),
            alnum: !text.is_empty() && text.chars().all(|v| ucd::is_alpha(v) || ucd::is_numeric(v)),
        }
    }
    /// 数学标识符或其连续的连接符。
    fn token(self) -> bool {
        self.id || self.connector()
    }
    /// 修饰符 ˆ 既可属于 Unicode 字母，也明确作为连接符，在脚标切分时优先处理。
    fn connector(self) -> bool {
        matches!(self.text, "^" | "_" | "ˆ" | "~")
    }
    /// 上下标连续区域内可以保留的正负号。
    fn sign(self) -> bool {
        matches!(self.text, "+" | "-" | "−" | "–" | "⁻" | "⁺")
    }
    /// 作者名后紧随的交叉标记。
    fn author(self) -> bool {
        matches!(self.text, "*" | "†" | "‡" | "∗")
    }
    /// 与原字的多码点字母判定保持一致。
    fn alpha(self) -> bool {
        !self.text.is_empty() && self.text.chars().all(ucd::is_alpha)
    }
    /// 数字含上标和圈号，引用识别另检查十进制标记。
    fn digit(self) -> bool {
        !self.text.is_empty() && self.text.chars().all(ucd::is_digit)
    }
    /// 同一脚标串内字符应有相近基线和字形中心。
    fn aligned(self, r: Self) -> bool {
        let (Some(x), Some(y), Some(a), Some(b)) = (self.origin, r.origin, self.b, r.b) else {
            return false;
        };
        let scale = self.h.max(r.h).max(1.);
        (x - y).abs() <= (0.06 * scale).max(0.35)
            && (geo::center(a)[1] - geo::center(b)[1]).abs() <= (0.3 * scale).max(0.75)
    }
}
/// 将少于十六个字符的方括号引用保留为一个有脚标支持的整体。
fn citations(c: &[Cell], roles: &[ScriptRole]) -> HashSet<usize> {
    let mut keep = HashSet::new();
    for (i, x) in c.iter().enumerate() {
        let right = match x.text {
            "[" => "]",
            "［" => "］",
            _ => continue,
        };
        if let Some(j) = (i + 1..c.len().min(i + 16)).find(|&j| c[j].text == right)
            && (i + 1..j).any(|k| roles[k] != Body && c[k].alnum)
        {
            keep.extend(i..=j)
        }
    }
    keep
}
/// 查找指定方向的最近可见候选，保留空串与空格的区别。
fn nearest(c: &[Cell], i: usize, forward: bool) -> Option<usize> {
    if forward {
        (i + 1..c.len()).find(|&j| !c[j].space)
    } else {
        (0..i).rev().find(|&j| !c[j].space)
    }
}
/// 脚标必须相邻于正文基字，且沿法线存在可测量偏移。
fn adjacent(c: &[Cell], i: usize, roles: &[ScriptRole]) -> bool {
    if i == 0 || roles[i - 1] != Body || !c[i - 1].id {
        return false;
    }
    let (l, r) = (c[i - 1], c[i]);
    let (Some(x), Some(y), Some(a), Some(b)) = (l.origin, r.origin, l.b, r.b) else {
        return false;
    };
    (geo::axis_overlap(a, b, 1, false) > 0.
        || (a[0] - b[2]).max(b[0] - a[2]) <= (0.5 * l.h).max(2.))
        && (y - x).abs() >= (0.08 * l.h).max(0.35)
}
struct Token {
    range: Range<usize>,
    ids: Vec<usize>,
    split: Option<usize>,
}
/// 按连接符、完整英文单词后数字和首个基线变化点切分串。
fn split(c: &[Cell], roles: &[ScriptRole], range: Range<usize>, ids: &[usize]) -> Option<usize> {
    if ids.len() < 2 {
        return None;
    }
    let first = ids[0];
    let initial = c[first];
    if first > range.start {
        return Some(ids[1]);
    }
    let marked = ids[1..].iter().copied().find(|&i| roles[i] != Body);
    if roles[first] == Body
        && let Some(pos) = marked
        && pos - range.start >= 2
        && (range.start..pos).all(|i| roles[i] == Body && c[i].alpha())
        && (pos..range.end).all(|i| roles[i] == Sup && c[i].digit())
    {
        return Some(pos);
    }
    for pair in ids.windows(2) {
        let pos = pair[1];
        if pos > pair[0] + 1
            || (pair[0] > first && c[pair[0]].connector())
            || initial
                .origin
                .zip(c[pos].origin)
                .is_some_and(|(x, y)| (x - y).abs() > (0.06 * initial.h).max(0.35))
        {
            return Some(pos);
        }
    }
    if roles[first] == Body { marked } else { None }
}
/// 同一个基字符重复出现或已有几何切分证据时，建立可信的同族脚标模式。
fn tokens(c: &[Cell], roles: &[ScriptRole]) -> Vec<Token> {
    let mut groups = HashMap::<&str, (usize, bool)>::new();
    let mut words = vec![];
    let mut i = 0;
    while i < c.len() {
        if !c[i].token() {
            i += 1;
            continue;
        }
        let start = i;
        let mut ids = vec![];
        while i < c.len() && c[i].token() {
            if c[i].id {
                ids.push(i)
            }
            i += 1
        }
        let range = start..i;
        let split = split(c, roles, range.clone(), &ids);
        if ids.len() >= 2 {
            let g = groups.entry(c[ids[0]].text).or_default();
            g.0 += 1;
            g.1 |= split.is_some() || range.clone().any(|i| c[i].connector());
        }
        words.push(Token { range, ids, split })
    }
    for t in &mut words {
        if t.ids.len() >= 2 && t.split.is_none() {
            let (n, known) = groups[c[t.ids[0]].text];
            if n >= 3 || known {
                t.split = Some(t.ids[1])
            }
        }
    }
    words
}
/// 先恢复稳定基字符，再依据其基线中位数为剩余未标记字形赋角色。
fn assign(c: &[Cell], r: &mut [ScriptRole], word: &Token) {
    let ids = &word.ids;
    if ids.len() < 2 {
        return;
    }
    if r[ids[0]] == Sup && ids.len() >= 3 && ids[1..].iter().all(|&i| r[i] == Body && c[i].alpha())
    {
        return;
    }
    let Some(pos) = word.split else {
        if ids.iter().all(|&i| r[i] != Body) {
            r[word.range.clone()].fill(Body)
        }
        return;
    };
    let base = &ids[..ids.partition_point(|&i| i < pos)];
    let origins = base.iter().filter_map(|&i| c[i].origin).collect::<Vec<_>>();
    let origin = (!origins.is_empty()).then(|| median(origins));
    let height = median(base.iter().map(|&i| c[i].h).filter(|&h| h > 0.).collect());
    for i in word.range.clone() {
        if i < pos || c[i].connector() {
            r[i] = Body;
            continue;
        }
        if r[i] == Body
            && let Some((a, b)) = origin.zip(c[i].origin)
            && (b - a).abs() >= (0.08 * height).max(0.35)
        {
            r[i] = if b > a { Sub } else { Sup }
        }
    }
}
/// 补全脚标中的空格分隔运算符和下一标识符，要求两处均与种子对齐。
fn close(c: &[Cell], r: &mut [ScriptRole]) {
    let seeds = r.to_vec();
    for (i, v) in seeds.into_iter().enumerate() {
        if v == Body || !c[i].id {
            continue;
        }
        if let Some(j) = nearest(c, i, true)
            && j - i <= 3
            && matches!(c[j].text, "+" | "-" | "−" | "–")
            && let Some(k) = nearest(c, j, true)
            && k - j <= 3
            && c[k].id
            && c[i].aligned(c[j])
            && c[i].aligned(c[k])
        {
            r[j] = v;
            r[k] = v
        }
    }
}
/// 连字符两侧至少各两个原始脚标且同基线，才允许补回紧凑后缀。
fn suffixes(c: &[Cell], raw: &[ScriptRole], r: &mut [ScriptRole]) {
    for j in 1..c.len().saturating_sub(1) {
        if !matches!(c[j].text, "-" | "−" | "–") {
            continue;
        }
        let v = r[j - 1];
        if v == Body || !c[j - 1].id {
            continue;
        }
        let mut left = j - 1;
        while left > 0 && r[left - 1] == v && c[left - 1].id {
            left -= 1
        }
        if j - left < 2 || left == 0 || r[left - 1] != Body || !c[left - 1].id {
            continue;
        }
        let mut end = j + 1;
        while end < c.len() && c[end].id {
            end += 1
        }
        if end - j >= 3 && (j..end).all(|i| raw[i] == v && c[j - 1].aligned(c[i])) {
            r[j..end].fill(v)
        }
    }
}
/// 保护前方有可信基字符的下标，并沿短且对齐的运算符链传递。
fn subs(c: &[Cell], r: &[ScriptRole], words: &[Token]) -> HashSet<usize> {
    let mut keep = HashSet::new();
    for t in words {
        let mut base = false;
        for &i in &t.ids {
            if r[i] == Body {
                base = true
            }
            if r[i] == Sub && (base || adjacent(c, i, r)) {
                keep.insert(i);
            }
        }
    }
    let mut stack = keep.iter().copied().collect::<Vec<_>>();
    while let Some(i) = stack.pop() {
        for j in i.saturating_sub(5)..(i + 6).min(c.len()) {
            if keep.contains(&j) || r[j] != Sub || !c[j].id || !c[i].aligned(c[j]) {
                continue;
            }
            if (i.min(j) + 1..i.max(j))
                .all(|k| c[k].space || c[k].connector() || c[k].sign() || c[k].text == ".")
            {
                keep.insert(j);
                stack.push(j)
            }
        }
    }
    keep
}
/// 移除孤立标点，保留作者标记、小数点、引用分隔符及对齐的尾括号。
fn punctuation(c: &[Cell], r: &mut [ScriptRole], raw: &[ScriptRole], cite: &HashSet<usize>) {
    let seeds = r.to_vec();
    for (i, role) in seeds.into_iter().enumerate() {
        let t = c[i];
        if role == Body || cite.contains(&i) || t.alnum || t.author() {
            continue;
        }
        if i > 0
            && i + 1 < r.len()
            && [i - 1, i + 1].iter().all(|&j| {
                r[j] == role
                    && match t.text {
                        "," | "，" => c[j].alnum || c[j].author(),
                        "." => c[j].digit(),
                        _ => false,
                    }
            })
        {
            continue;
        }
        if t.sign()
            && [false, true]
                .iter()
                .filter_map(|&d| nearest(c, i, d))
                .any(|j| j.abs_diff(i) <= 3 && r[j] == role && c[j].digit())
        {
            continue;
        }
        if matches!(t.text, ")" | "）")
            && i >= 2
            && role == Sup
            && r[i - 2] == Body
            && c[i - 2].alpha()
            && r[i - 1] == role
            && raw[i] == role
            && c[i - 1].alpha()
            && c[i - 1].aligned(t)
        {
            continue;
        }
        r[i] = Body
    }
}
/// 在正文、公式及文献引用的不同上下文中收紧几何候选，并保留成组数字。
pub(crate) fn refine(
    chars: &[Char],
    c: &[Cell],
    g: &PdfPageTextGeometry,
    raw: &[ScriptRole],
    formula: bool,
) -> Vec<ScriptRole> {
    let mut r = raw.to_vec();
    if r.iter().all(|&v| v == Body) {
        return r;
    }
    let cite = citations(c, raw);
    let mut numbers = HashSet::new();
    if c.iter()
        .zip(raw)
        .any(|(x, &v)| v == Sup && !x.text.is_empty() && x.text.chars().all(ucd::is_decimal))
    {
        let mut records = scripts::records(chars, g, &HashSet::new());
        for rec in &mut records {
            rec.4 = -1
        }
        let roles = raw.iter().map(|v| *v as u8).collect::<Vec<_>>();
        numbers.extend(
            docvortex_core::scripts::numeric_indices(records, &roles)
                .into_iter()
                .filter(|&i| raw[i] == Sup),
        )
    }
    let words = tokens(c, raw);
    let mut mixed = false;
    for t in &words {
        if t.ids.is_empty()
            || t.range.clone().any(|i| cite.contains(&i))
            || t.range.clone().all(|i| numbers.contains(&i))
        {
            continue;
        }
        let a = &r[t.range.clone()];
        if a.iter().all(|&v| v == Body) {
            continue;
        }
        mixed |= a.contains(&Sup) && a.contains(&Sub);
        assign(c, &mut r, t)
    }
    close(c, &mut r);
    if !formula {
        if mixed {
            for (i, v) in r.iter_mut().enumerate() {
                if !cite.contains(&i) {
                    *v = Body
                }
            }
        }
        let marked = (0..r.len())
            .filter(|&i| r[i] != Body && c[i].alnum)
            .collect::<Vec<_>>();
        if marked.len() >= 2
            && c.iter().enumerate().any(|(i, t)| {
                matches!(t.text, "∑" | "∫")
                    || t.text == "×"
                        && i > 0
                        && i + 1 < c.len()
                        && !c[i - 1].space
                        && !c[i + 1].space
            })
        {
            for (i, v) in r.iter_mut().enumerate() {
                if !cite.contains(&i) {
                    *v = Body
                }
            }
        }
        for (i, t) in c.iter().enumerate() {
            if !matches!(t.text, "/" | "⁄") {
                continue;
            }
            let a = marked.partition_point(|&j| j + 5 < i);
            let b = marked.partition_point(|&j| j <= i + 5);
            if a < b && marked[a] < i && marked[b - 1] > i {
                for &j in &marked[a..b] {
                    if !cite.contains(&j) {
                        r[j] = Body
                    }
                }
            }
        }
    }
    let protected = subs(c, &r, &words);
    for (i, v) in r.iter_mut().enumerate() {
        if *v == Sub && c[i].id && !cite.contains(&i) && !protected.contains(&i) {
            *v = Body
        }
    }
    punctuation(c, &mut r, raw, &cite);
    if !formula {
        suffixes(c, raw, &mut r)
    }
    r
}
/// 二维数学簇只保留成对脚标、方括号引用和可信的孤立指数。
pub(super) fn strong(
    chars: &[Char],
    c: &[Cell],
    g: &PdfPageTextGeometry,
) -> Result<Vec<ScriptRole>> {
    let raw = classify_char_script_roles(chars, g, &HashSet::new())?;
    let mut keep = scripts::paired(chars, &raw, g);
    for i in citations(c, &raw) {
        if raw[i] != Body {
            keep.insert(i, raw[i]);
        }
    }
    for i in 1..raw.len() {
        if raw[i] == Sup
            && c[i].id
            && c[i - 1].h > 0.
            && c[i].h <= 0.8 * c[i - 1].h
            && !nearest(c, i, true).is_some_and(|k| c[k].token())
            && adjacent(c, i, &raw)
        {
            keep.insert(i, Sup);
        }
    }
    Ok((0..raw.len())
        .map(|i| keep.get(&i).copied().unwrap_or(Body))
        .collect())
}
/// 英文首词中放大的下沉首字母与后续小写字母若对齐则全部保护为正文。
pub(crate) fn drop_cap(c: &[Cell]) -> usize {
    let n = c
        .iter()
        .take_while(|x| x.text.is_ascii() && x.alpha())
        .count();
    if !(3..=12).contains(&n)
        || !c[0].text.chars().all(ucd::is_upper)
        || !c[1..n].iter().all(|x| x.text.chars().all(ucd::is_lower))
        || c[..n].iter().any(|x| x.b.is_none() || x.origin.is_none())
    {
        return 0;
    }
    let tail = &c[1..n];
    let cap = c[0].b.unwrap();
    let h = median(
        tail.iter()
            .map(|x| x.b.unwrap()[3] - x.b.unwrap()[1])
            .collect(),
    );
    let height = cap[3] - cap[1];
    let baseline = median(tail.iter().map(|x| x.origin.unwrap()).collect());
    if h > 0.
        && height >= 3. * h
        && (cap[1] + 0.25 * height..=cap[1] + 0.7 * height).contains(&baseline)
        && c[0].origin.unwrap() - baseline >= 1.2 * h
        && (-0.1 * h..=1.5 * h).contains(&(tail[0].b.unwrap()[0] - cap[2]))
        && tail.iter().all(|x| {
            (x.origin.unwrap() - baseline).abs() <= 0.15 * h
                && (0.5 * h..=1.5 * h).contains(&x.h)
                && x.b.unwrap()[0] >= cap[2] - 0.1 * h
        })
    {
        n
    } else {
        0
    }
}
