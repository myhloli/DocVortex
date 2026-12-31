//! 原生公式组装。依靠字形、分数横线、字号和行距还原二维结构，单独保护右侧编号。
use super::*;
use serde_json::{Value, json};
use std::collections::BTreeSet;
/// 私用区小数点仅允许位于编号中的两个十进制数字段之间。
static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[(（﹙]\s*(?:(?:[A-Za-z]\s*\.?\s*)?\d+(?:\s*[.．\-－\uE000-\uF8FF\U000F0000-\U000FFFFD\U00100000-\U0010FFFD]\s*\d+)*\s*[a-z]?|[ivx]{1,4}|[IVX]{1,4}|[Ⅰ-Ⅻⅰ-ⅻ]|\*)\s*[)）﹚]").unwrap()
});
/// 编号须与正文之间有明确分隔符，整行仅有编号时前缀为空。
pub(crate) fn trailing(text: &str) -> Option<(&str, &str)> {
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"^(?:(.*[\s.…·•—\-]))?({})$", NUMBER.as_str())).unwrap()
    });
    let m = SUFFIX.captures(text.trim_matches(ucd::is_space))?;
    Some((
        m.get(1)
            .map_or("", |s| s.as_str().trim_end_matches(ucd::is_space)),
        m.get(2)?.as_str(),
    ))
}
/// 当最右侧窄片段与主体间隙足够大时，编号可以从分式中行移动到末行。
fn sidecar(anchor: (&Item, Box4), members: &[(&Item, Box4)], em: f64) -> bool {
    let (l, b) = anchor;
    let Some(body) = union(
        members
            .iter()
            .filter(|(p, _)| p.source_index != l.source_index)
            .map(|p| p.1),
    ) else {
        return false;
    };
    let outer = geo::union_pair(b, body);
    let h = em.max(0.1);
    b[0] >= body[2]
        && b[2] >= outer[2] - (0.1 * h).max(0.5)
        && (b[2] - b[0]).max(0.) <= 2. * h
        && b[0] - body[2] > (2.5 * h).max(0.08 * (outer[2] - outer[0]).max(0.1))
}
/// 聚合视觉行，移动分离的编号，并保留完整源行的外框、紧框和字形成员。
pub(crate) fn block(
    members: &[(&Item, Box4)],
    size: Size,
    angle: i32,
    anchor: i64,
    member_ids: bool,
) -> Result<Option<Value>> {
    if members.is_empty() {
        return Ok(None);
    }
    let tag = members
        .iter()
        .find(|(l, _)| l.source_index == anchor)
        .and_then(|(l, _)| trailing(&l.text));
    let em = median(members.iter().map(|(l, b)| l.height(*b)).collect());
    let tolerance = (0.35 * em).max(1.5);
    let y = |b| geo::center(b)[1];
    let mut order = members.to_vec();
    order.sort_by(|(l, a), (r, b)| {
        y(*a)
            .total_cmp(&y(*b))
            .then(a[0].total_cmp(&b[0]))
            .then(l.source_index.cmp(&r.source_index))
    });
    let mut rows: Vec<Vec<(&Item, Box4)>> = vec![];
    for part in order {
        if rows.last().is_none_or(|row| {
            (y(part.1) - median(row.iter().map(|p| y(p.1)).collect())).abs() > tolerance
        }) {
            rows.push(vec![])
        }
        rows.last_mut().unwrap().push(part)
    }
    let mut tail = None;
    let mut anchor_seen = false;
    let mut text = vec![];
    let n = rows.len();
    for (i, mut row) in rows.into_iter().enumerate() {
        let mut changed;
        if i + 1 < n
            && !anchor_seen
            && let Some(&p) = row.iter().find(|(l, _)| l.source_index == anchor)
        {
            anchor_seen = true;
            if let Some((prefix, marker)) = trailing(&p.0.text) {
                if prefix.is_empty() {
                    row.retain(|(l, _)| l.source_index != anchor)
                } else {
                    changed = p.0.clone();
                    changed.text = prefix.to_string();
                    for part in row.iter_mut().filter(|(l, _)| l.source_index == anchor) {
                        part.0 = &changed
                    }
                }
                tail = Some(marker.to_string());
            } else if sidecar(p, members, em) {
                row.retain(|(l, _)| l.source_index != anchor);
                tail = Some(p.0.text.trim_matches(ucd::is_space).into())
            }
        }
        let t = lines::visual_row(row, size)?;
        if !t.is_empty() {
            text.push(t)
        }
    }
    text.extend(tail.filter(|t| !t.is_empty()));
    let mut content = docvortex_core::text_pipeline::clean_pdf_text(&text.join("\n"), true, false);
    if let Some((_, marker)) = tag
        && let Some(base) = content.trim_end_matches(ucd::is_space).strip_suffix(marker)
        && let Some(tagged) = docvortex_common::content::text::build_tagged_formula_content(
            base.trim_end_matches(ucd::is_space),
            marker,
        )
    {
        content = tagged
    }
    if content.trim_matches(ucd::is_space).is_empty() {
        return Ok(None);
    }
    let lines = members.iter().map(|m| m.0);
    let mut block = json!({"type":"equation","bbox":union(lines.clone().map(|l|l.bbox)),"angle":angle,"content":content});
    if let Some(tight) = lines::tight_group(lines.clone(), size) {
        block["_tight_output_bbox"] = json!(tight)
    }
    if member_ids {
        block["_formula_members"] = json!(lines.clone().map(|l| l.source_index).collect::<Vec<_>>())
    }
    if lines.clone().any(|l| !l.layout_glyph_ranges.is_empty()) {
        lines::retain_members(&mut block, lines, true)
    }
    Ok(Some(block))
}
/// 图外的分式仅在成功生成公式块后认领来源，重复命中的组按先到先得处理。
pub(crate) fn detached(
    groups: &[Vec<&Item>],
    size: Size,
    layout: bool,
) -> Result<(Vec<Value>, BTreeSet<i64>)> {
    let mut blocks = vec![];
    let mut used = BTreeSet::new();
    for group in groups {
        if group.is_empty() || group.iter().any(|l| used.contains(&l.source_index)) {
            continue;
        }
        let members = group.iter().map(|&l| (l, l.ink())).collect::<Vec<_>>();
        if let Some(mut v) = block(&members, size, 0, group[0].source_index, false)? {
            lines::retain_members(&mut v, group.iter().copied(), layout);
            blocks.push(v);
            used.extend(group.iter().map(|l| l.source_index))
        }
    }
    Ok((blocks, used))
}
pub(crate) mod vector;
/// 单独成行的编号不能含表达式前缀。
pub(crate) fn marker(text: &str) -> Option<&str> {
    trailing(text).and_then(|(prefix, n)| prefix.is_empty().then_some(n))
}
const OPERATORS: &str = "=<>≤≥≠≈∝∈∑∫√±×÷−";
/// 文本运算符还包含 Unicode 数学符号及单字符分数。
fn operator(text: &str) -> bool {
    text.chars().any(|c| {
        OPERATORS.contains(c)
            || ucd::category(c) == "Sm"
            || matches!(c,'↉'|'¼'..='¾'|'\u{2150}'..='\u{215e}')
    })
}
/// 公式和标题共同使用水平、垂直投影的长度与中心。
fn width(b: Box4) -> f64 {
    b[2] - b[0]
}
/// 返回当前坐标系中的墨迹高度。
fn height(b: Box4) -> f64 {
    b[3] - b[1]
}
/// 计算当前方向下的水平中心。
fn cx(b: Box4) -> f64 {
    geo::center(b)[0]
}
/// 计算当前方向下的垂直中心。
fn cy(b: Box4) -> f64 {
    geo::center(b)[1]
}

pub(crate) mod derivation;
/// 保留字形证据确认的短变量积，混合字号或整词斜体才计入集合。
pub(crate) fn math_words(l: &Item) -> HashSet<String> {
    let mut out = l.native_math_words.clone();
    let members = l
        .chars
        .iter()
        .filter(|c| c.text.chars().all(ucd::is_printable))
        .collect::<Vec<_>>();
    let text = members.iter().map(|c| c.text.as_str()).collect::<String>();
    let mut offset = 0;
    let mut cursor = 0;
    for m in re!(r"\b[a-z]{3,4}\b").find_iter(&text) {
        cursor += text[offset..m.start()].chars().count();
        offset = m.start();
        let end = (cursor + m.len()).min(members.len());
        if cursor >= end {
            continue;
        }
        let part = &members[cursor..end];
        let lo = part.iter().map(|c| c.font.size).reduce(f64::min).unwrap();
        let hi = part.iter().map(|c| c.font.size).reduce(f64::max).unwrap();
        if part.iter().all(|c| c.font.flags & 64 != 0) || lo > 0. && lo <= 0.85 * hi {
            out.insert(m.as_str().to_owned());
        }
    }
    out
}
/// 公式内的函数名和大写变量不是自然语言，中文和西里尔文分别按独立词形处理。
pub(crate) fn display_prose(text: &str) -> bool {
    if re!(r"[\u3400-\u9fff]").find_iter(text).take(2).count() == 2
        || re!(r"\b([A-Za-z]{4,})-\d+\b")
            .captures_iter(text)
            .any(|c| c[1].bytes().filter(u8::is_ascii_lowercase).count() >= 3)
    {
        return true;
    }
    let r = roles::residue(text);
    if re!(r"\b[A-Za-z]{3,}\b").find_iter(&r).any(|m| {
        !r[m.end()..]
            .trim_start_matches(ucd::is_space)
            .starts_with(['(', '['])
            && !matches!(
                m.as_str().to_ascii_lowercase().as_str(),
                "lim"
                    | "sin"
                    | "cos"
                    | "tan"
                    | "log"
                    | "exp"
                    | "min"
                    | "max"
                    | "with"
                    | "and"
                    | "for"
            )
            && !re!(r"^[a-z]{0,2}[A-Z]{2,}$").is_match(m.as_str())
    }) {
        return true;
    }
    let lengths = roles::cyrillic(&r, true)
        .map(|v| v.chars().count())
        .collect::<Vec<_>>();
    lengths.len() >= 3
        || lengths.iter().any(|&n| n >= 4)
        || lengths.iter().filter(|&&n| n >= 3).count() >= 2
}
/// 脱离正文的数学片段只屏蔽已证实的变量词，已接回句尾标记的行仍属正文。
pub(crate) fn detached_prose(l: &Item) -> bool {
    if l.paragraph_terminal && l.text.ends_with('▲') {
        return true;
    }
    let words = math_words(l);
    if words.is_empty() {
        return display_prose(&l.text);
    }
    let t = re!(r"\b[a-z]{3,4}\b").replace_all(&l.text, |c: &regex::Captures| {
        if words.contains(&c[0]) {
            "x".to_owned()
        } else {
            c[0].to_owned()
        }
    });
    display_prose(&t)
}
/// 对行内二维片段统一恢复正文属性和视觉行顺序。
fn paragraph(members: &[(&Item, Box4)], size: Size, em: f64) -> Result<Item> {
    use lines::merge::{fuse, paired};
    let mut sorted = members.to_vec();
    sorted.sort_by(|a, b| {
        a.1[1]
            .total_cmp(&b.1[1])
            .then_with(|| a.1[0].total_cmp(&b.1[0]))
    });
    let mut groups: Vec<Vec<(&Item, Box4)>> = vec![];
    for pair in sorted {
        if let Some(g) = groups.iter_mut().find(|g| {
            g.iter()
                .any(|p| geo::axis_overlap(pair.1, p.1, 1, true) >= 0.55)
        }) {
            g.push(pair)
        } else {
            groups.push(vec![pair])
        }
    }
    let rows = members
        .iter()
        .enumerate()
        .map(|(i, &(line, b))| lines::Row {
            line,
            b,
            h: line.height(b),
            i,
        })
        .collect::<Vec<_>>();
    let mut merged = fuse(&rows, em, false, paired(&rows, em)?, size)?;
    merged.text = groups
        .into_iter()
        .map(|group| lines::visual_row(group, size))
        .collect::<Result<Vec<_>>>()?
        .join(" ");
    merged.paragraph_formula_context = true;
    merged.formula_candidate_only = false;
    Ok(merged)
}
/// 从字符紧框读取有效几何；缺失或退化时不推断公式归属。
fn tight(c: &Char) -> Option<Box4> {
    geo::normalize(c.tight_bbox.flatten(), false)
}
/// 字形有明确空隙而提取文字紧贴闭合符时，恢复等式编号前的空格。
pub(crate) fn spacing(lines: &mut [Item]) {
    static END: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"([|)）\]}}])({})$", NUMBER.as_str())).unwrap());
    for l in lines {
        if l.angle != 0 || l.chars.is_empty() || !l.text.ends_with([')', '）', '﹚']) {
            continue;
        }
        let Some(m) = END.captures(&l.text).and_then(|c| c.get(2)) else {
            continue;
        };
        if !operator(&l.text[..m.start()]) {
            continue;
        }
        let label = m.as_str().split_whitespace().collect::<String>();
        let glyphs = l
            .chars
            .iter()
            .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty())
            .collect::<Vec<_>>();
        let n = label.chars().count();
        if glyphs.len() <= n {
            continue;
        }
        let i = glyphs.len() - n;
        if glyphs[i..]
            .iter()
            .map(|c| c.text.as_str())
            .collect::<String>()
            != label
        {
            continue;
        }
        if let (Some(a), Some(b)) = (tight(glyphs[i - 1]), tight(glyphs[i]))
            && b[0] - a[2] >= 0.45 * l.height(l.bbox)
        {
            l.text.insert(m.start(), ' ')
        }
    }
}
/// 只有正文换行且分数横线与上下字形匹配时才接回行首的希腊字母分式。
pub(crate) fn leading(
    mut rows: Vec<Item>,
    rules: &[PdfDrawingLine],
    size: Size,
) -> Result<Vec<Item>> {
    let initial = rows.len();
    let mut removed = HashSet::new();
    for i in 0..initial {
        let a = &rows[i];
        if removed.contains(&i)
            || a.angle != 0
            || a.semantic_type.is_some()
            || !re!(r"^[\dα-ωΑ-Ω+−-]{1,8}$").is_match(a.text.trim_matches(ucd::is_space))
            || !re!(r"[α-ωΑ-Ω]").is_match(&a.text)
        {
            continue;
        }
        let em = a.height(a.bbox);
        for (j, b) in rows.iter().enumerate() {
            if i == j
                || removed.contains(&j)
                || b.angle != 0
                || b.semantic_type.is_some()
                || re!(r"[\u4e00-\u9fff]").find_iter(&b.text).count() < 4
                || !re!(r"^\s*[α-ωΑ-Ω]").is_match(&b.text)
            {
                continue;
            }
            let Some(ink) = b
                .chars
                .iter()
                .find(|c| !c.text.trim_matches(ucd::is_space).is_empty())
                .and_then(|c| {
                    geo::normalize(Some(c.tight_bbox.flatten().unwrap_or(c.bbox.0)), false)
                })
            else {
                continue;
            };
            if !rules.iter().any(|v| {
                let r = v.bbox;
                v.orientation == Orientation::Horizontal
                    && (0.5 * width(a.bbox)..=1.5 * em).contains(&width(r))
                    && (r[0]..=r[2]).contains(&cx(ink))
                    && a.bbox[1] < r[1]
                    && r[1] < ink[3]
                    && geo::axis_overlap(r, a.bbox, 0, true) >= 0.7
                    && ink[3] > a.bbox[1]
                    && ink[3] - a.bbox[1] <= 2.5 * em
            }) || !rows.iter().enumerate().any(|(k, l)| {
                k != i
                    && k != j
                    && !removed.contains(&k)
                    && l.text.chars().count() >= 20
                    && l.bbox[3] <= a.bbox[1] + 0.2 * em
                    && a.bbox[1] - l.bbox[3] <= em
                    && (l.bbox[0] - b.bbox[0]).abs() <= em
            }) {
                continue;
            }
            let mut merged = paragraph(&[(a, a.bbox), (b, b.bbox)], size, em)?;
            merged.text = format!(
                "{}/{}",
                a.text.trim_matches(ucd::is_space),
                b.text.trim_start_matches(ucd::is_space)
            );
            merged.semantic_type = Some("text".into());
            merged.title_suppressed = true;
            removed.extend([i, j]);
            rows.push(merged);
            break;
        }
    }
    let mut i = 0;
    rows.retain(|_| {
        i += 1;
        !removed.contains(&(i - 1))
    });
    rows.sort_by(|a, b| {
        a.bbox[1]
            .total_cmp(&b.bbox[1])
            .then_with(|| a.bbox[0].total_cmp(&b.bbox[0]))
            .then(a.source_index.cmp(&b.source_index))
    });
    Ok(rows)
}
pub(crate) mod ink;

use graphics::bbox;
use lines::Row;
use lines::merge::intersects;
pub(crate) mod fragments;
pub(crate) mod sentences;
type Claimed = BTreeSet<i64>;
type Blocks = (Vec<Value>, Claimed);
/// 取块裁剪框，在尚未获取字形紧框时保留原始框。
pub(crate) fn output(v: &Value) -> Box4 {
    if v["_tight_output_bbox"].is_array() {
        std::array::from_fn(|i| v["_tight_output_bbox"][i].as_f64().expect("formula box"))
    } else {
        bbox(v)
    }
}
/// 公式边界带只排除整体处于页首或页尾的分量。
fn margin(b: Box4, h: f64) -> bool {
    let m = 0.05 * h;
    b[3] <= m || b[1] >= h - m
}
/// 以实际墨迹框建立转正后的公式成员，同时保留源行位置。
fn ink_row(i: usize, l: &Item, size: Size) -> Row<'_> {
    let b = geo::rotate(l.ink(), size, l.angle);
    Row {
        i,
        line: l,
        b,
        h: l.height(b),
    }
}
/// 求非空公式组在当前坐标系的包围框。
fn bounds(rows: &[Row]) -> Box4 {
    union(rows.iter().map(|r| r.b)).expect("formula members")
}
/// 按判定顺序传递成员，保留编号、原文字和原始坐标。
fn pairs<'a>(rows: &[Row<'a>]) -> Vec<(&'a Item, Box4)> {
    rows.iter().map(|r| (r.line, r.b)).collect()
}
/// 正文证据包含西里尔小写词，数学函数名与独立标记另外判断。
fn word_count(s: &str, n: usize) -> usize {
    re!(r"\b[A-Za-z]+\b")
        .find_iter(s)
        .filter(|m| m.len() >= n)
        .count()
        + roles::cyrillic(s, false)
            .filter(|w| w.chars().count() >= n)
            .count()
}
/// 除去变量和运算式以后仍有足够多自然语言的行不能被独立公式吞入。
pub(crate) fn substantial(s: &str) -> bool {
    if !roles::prose(s, 3) {
        return false;
    }
    let text = roles::residue(s);
    text.chars()
        .filter(|c| ('㐀'..='鿿').contains(c))
        .nth(3)
        .is_some()
        || word_count(&text, 2) >= 3
}
/// 比较扩张前后的交叠量，原先的局部交集不能成为吞入另一公式的依据。
fn collision(b: Box4, replace: &[usize], blocks: &[Value], threshold: f64, growth: bool) -> bool {
    let old = replace
        .iter()
        .map(|&i| output(&blocks[i]))
        .collect::<Vec<_>>();
    collision_with(
        b,
        &old,
        blocks
            .iter()
            .enumerate()
            .filter_map(|(i, v)| (!replace.contains(&i)).then_some(v)),
        threshold,
        growth,
    )
}
/// 按当前仍有效的块序列核对扩框增长；方向公式与整页公式共用碰撞判定。
fn collision_with<'a>(
    b: Box4,
    old: &[Box4],
    mut others: impl Iterator<Item = &'a Value>,
    threshold: f64,
    growth: bool,
) -> bool {
    others.any(|v| {
        let a = output(v);
        if growth
            && v["type"] == "equation"
            && intersects(b, a)
            && !old.iter().any(|&p| intersects(p, a))
        {
            return true;
        }
        if geo::overlap(b, a, true) < threshold {
            return false;
        }
        let new = old
            .iter()
            .filter(|&&p| geo::overlap(p, a, true) < threshold)
            .count();
        new == old.len()
            || growth
                && new > 0
                && (geo::overlap(a, b, false)
                    - old.iter().map(|&p| geo::overlap(a, p, false)).sum::<f64>())
                    * geo::area(a)
                    >= threshold * geo::area(a).min(geo::area(b))
    })
}
/// 统计中日韩统一汉字及扩展 A，单个变量不视为完整正文。
fn han(s: &str) -> usize {
    s.chars().filter(|c| ('㐀'..='鿿').contains(c)).count()
}
/// 从公式前缀排除成对括号和表达式，要求至少两个独立的自然语言片段。
pub(crate) fn prose_prefix(s: &str) -> bool {
    let residue = roles::residue(s);
    let t = re!(r"[({\[（［【｛][^)}\]）］】｝]*[)}\]）］】｝]").replace_all(&residue, " ");
    han(&t) >= 2
        || t.split(ucd::is_space)
            .filter(|w| {
                re!(r"[A-Za-z]{2,}").is_match(w) || roles::cyrillic(w, false).next().is_some()
            })
            .nth(1)
            .is_some()
}
/// 独立或前置引导点的圆括号编号，允许被提取为正文块而不吞入公式。
fn leader(s: &str) -> bool {
    trailing(s).is_some_and(|(prefix, _)| !re!(r"[^\s.…·•—-]").is_match(prefix))
}
/// 计算分量沿给定轴的非负间距。
fn gap(a: Box4, b: Box4, k: usize) -> f64 {
    (a[k] - b[k + 2]).max(b[k] - a[k + 2]).max(0.)
}
/// 从转正的局部行构造等式块，并只在实际写出后认领来源。
fn claim(result: &mut Blocks, rows: &[Row], size: Size, angle: i32, anchor: i64) -> Result<()> {
    if let Some(v) = block(&pairs(rows), size, angle, anchor, true)? {
        result.1.extend(rows.iter().map(|r| r.line.source_index));
        result.0.push(v)
    }
    Ok(())
}
pub(crate) mod bands;
pub(crate) mod cluster;
pub(crate) mod display;
pub(crate) mod peers;
pub(crate) mod spatial;
