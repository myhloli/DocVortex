//! 恢复跨过底色左边界的行外编号；只有字符与程序区网格两侧均匹配才拆分。
use super::*;
use docvortex_core::text_pipeline::clean_pdf_text;
type Widths = [Vec<f64>; 2];
/// 识别等宽字体惯用族名。
fn mono(name: &str) -> bool {
    let n = docvortex_common::assets::folded_path(&name.replace(['-', '_'], ""));
    [
        "mono",
        "courier",
        "consolas",
        "menlo",
        "typewriter",
        "fixed",
        "code",
    ]
    .iter()
    .any(|s| n.contains(s))
}
/// 没有字形时按行宽和已保存的字宽估计字符数量。
pub(crate) fn length(l: &Item) -> f64 {
    let n = l
        .chars
        .iter()
        .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty())
        .count();
    if n > 0 {
        return n as f64;
    }
    let w = (l.bbox[2] - l.bbox[0]).max(0.1);
    (w / l
        .median_glyph_width
        .filter(|v| *v != 0.)
        .unwrap_or(w)
        .max(0.1))
    .max(1.)
}
/// 字符计票时区分东亚全宽与普通字母，空格不参加统计。
pub(crate) fn support(items: &[&Item]) -> (f64, Widths) {
    let mut widths = [vec![], vec![]];
    let (mut total, mut votes) = (0., 0.);
    let family = |l: &Item| l.font_signature.as_ref().is_some_and(|s| mono(&s.0));
    for &l in items {
        let fallback = family(l);
        for c in &l.chars {
            if c.text.trim_matches(ucd::is_space).is_empty() {
                continue;
            }
            total += 1.;
            if fallback || mono(&c.font.name) {
                votes += 1.
            }
            let w = c.bbox.0[2] - c.bbox.0[0];
            if w.is_finite() && w > 0.1 {
                widths[usize::from(c.text.chars().next().is_some_and(ucd::is_wide))].push(w)
            }
        }
    }
    if total == 0. {
        for &l in items {
            let n = length(l);
            total += n;
            if family(l) {
                votes += n
            }
            if let Some(w) = l.median_glyph_width.filter(|&x| x > 0.) {
                widths[0].push(w)
            }
        }
    }
    (if total > 0. { votes / total } else { 0. }, widths)
}
/// 中位绝对偏差限制每组的字宽波动，两组都出现时同时限制比例。
pub(crate) fn stable(widths: &Widths) -> bool {
    if widths[0].len() + widths[1].len() < 3 {
        return false;
    }
    let mut m = [0.; 2];
    for (i, a) in widths.iter().enumerate().filter(|(_, a)| !a.is_empty()) {
        m[i] = median(a.clone());
        if median(a.iter().map(|v| (v - m[i]).abs()).collect()) / m[i].max(0.1) > 0.2 {
            return false;
        }
    }
    m.contains(&0.) || (1.25..=2.25).contains(&(m[1] / m[0]))
}
/// 从最紧密的六成行间距估计代码行距。
pub(crate) fn pitch(mut d: Vec<f64>) -> f64 {
    d.sort_by(f64::total_cmp);
    d.truncate((d.len() * 3).div_ceil(5));
    median(d)
}
/// 检验代码块中水平缩进和空行是否与固定的列距、行距相容。
pub(crate) fn spatial(lines: &[&Item], b: Box4, cell: f64) -> bool {
    let residual = |v: f64| (v - v.round_ties_even()).abs() <= 0.35;
    if lines.is_empty()
        || lines
            .iter()
            .filter(|l| residual((l.bbox[0] - b[0]) / cell.max(0.1)))
            .count()
            * 5
            < 4 * lines.len()
    {
        return false;
    }
    let mut sorted = lines.iter().map(|l| l.bbox).collect::<Vec<_>>();
    sorted.sort_by(|a, b| {
        (a[1] + a[3])
            .total_cmp(&(b[1] + b[3]))
            .then_with(|| a[0].total_cmp(&b[0]))
    });
    let mut rows = Vec::<Vec<Box4>>::new();
    for b in sorted {
        if let Some(row) = rows.iter_mut().find(|r| {
            r.iter()
                .any(|a| a[3].min(b[3]) - a[1].max(b[1]) >= 0.5 * (a[3] - a[1]).min(b[3] - b[1]))
        }) {
            row.push(b)
        } else {
            rows.push(vec![b])
        }
    }
    if rows.len() == 1 {
        return true;
    }
    let mut tops = rows
        .iter()
        .map(|r| r.iter().map(|b| b[1]).reduce(f64::min).unwrap())
        .collect::<Vec<_>>();
    tops.sort_by(f64::total_cmp);
    let d = tops
        .windows(2)
        .map(|p| p[1] - p[0])
        .filter(|&v| v > 0.)
        .collect::<Vec<_>>();
    let base = pitch(d.clone());
    base > 0. && d.iter().all(|v| residual(v / base))
}
/// 检查是否存在可见且非白的底色。
pub(crate) fn nonwhite(p: &PdfPathInfo) -> bool {
    p.fill_rgba
        .is_some_and(|[r, g, b, a]| a > 0 && r.min(g).min(b) <= 250)
}
/// 按面板边缘切分字形，任一字形跨界或两侧文本无法完整复原时原样保留。
fn split(
    line: &Item,
    texts: [&str; 2],
    b: Box4,
    size: Size,
    id: i64,
) -> Result<Option<(Item, Item)>> {
    let mut chars = [vec![], vec![]];
    let mut boxes = [vec![], vec![]];
    for c in &line.chars {
        let Some(x) = geo::normalize(Some(c.bbox.0), true) else {
            if !c.text.trim_matches(ucd::is_space).is_empty() {
                return Ok(None);
            }
            let i = usize::from(!chars[1].is_empty());
            chars[i].push(c.clone());
            continue;
        };
        let side = if x[2] <= b[0] && chars[1].is_empty() {
            0
        } else if x[0] >= b[0] && x[2] <= b[2] {
            1
        } else {
            return Ok(None);
        };
        chars[side].push(c.clone());
        boxes[side].push(x);
    }
    let mut out = vec![];
    for (k, g) in chars.into_iter().enumerate() {
        let Some(b) = geo::union(&boxes[k]) else {
            return Ok(None);
        };
        let raw = g.iter().map(|c| c.text.as_str()).collect::<String>();
        if clean_pdf_text(&raw, false, true) != texts[k] {
            return Ok(None);
        }
        let mut l = Item::new(
            texts[k].to_owned(),
            b,
            line.angle,
            if k == 0 { line.source_index } else { id },
            g,
        );
        l.visual_row_id = line.visual_row_id;
        l.run_index = line.run_index + k;
        l.split_from_row = true;
        l.preserve_split_boundary = true;
        l.fill(size)?;
        out.push(l)
    }
    let body = out.pop().unwrap();
    Ok(Some((out.pop().unwrap(), body)))
}
/// 只接受一个面板命中、至少三条邻行和两处程序语句边界的候选。
pub(super) fn markers(lines: &mut Vec<Item>, paths: &[PdfPathInfo], size: Size) -> Result<()> {
    static MARK: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*([0-9]{1,3}[.)])\s+(\S.*?)\s*$").unwrap());
    static PROGRAM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[;{}]\s*$|^\s*(?:def|class|if|for|while)\b.*:\s*$").unwrap());
    let [w, h] = size;
    let panels = paths
        .iter()
        .filter(|p| {
            let b = p.bbox;
            p.form_depth == 0
                && p.fill_visible
                && nonwhite(p)
                && b[2] - b[0] >= 0.5 * w
                && b[3] - b[1] >= 0.008 * h
                && geo::area(b) < 0.8 * w * h
                && p.rectangle_bboxes.contains(&b)
        })
        .map(|p| p.bbox)
        .collect::<Vec<_>>();
    if panels.is_empty() {
        return Ok(());
    }
    let mut next = lines.iter().map(|l| l.source_index).max().unwrap_or(-1) + 1;
    let mut splits = vec![];
    for (i, l) in lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.angle == 0 && l.text.as_bytes().first().is_some_and(u8::is_ascii_digit))
    {
        let Some(t) = MARK.captures(&l.text) else {
            continue;
        };
        let mut possible = panels.iter().filter(|b| {
            l.bbox[0] < b[0]
                && b[0] < l.bbox[2]
                && l.bbox[2] <= b[2]
                && (l.bbox[1] - b[1]).abs() < l.effective_height.max(1.)
        });
        let Some(&b) = possible.next() else { continue };
        if possible.next().is_some() {
            continue;
        }
        let Some((marker, body)) = split(l, [&t[1], &t[2]], b, size, next)? else {
            continue;
        };
        let mut members = vec![&body];
        members.extend(lines.iter().filter(|p| {
            !std::ptr::eq(*p, l) && p.angle == 0 && geo::overlap(p.bbox, b, false) >= 0.8
        }));
        if members.len() < 4
            || members.iter().any(|p| p.bbox[1] < body.bbox[1])
            || members[1..]
                .iter()
                .filter(|p| PROGRAM.is_match(&p.text))
                .count()
                < 2
        {
            continue;
        }
        let (votes, widths) = support(&members);
        if votes >= 0.8
            && stable(&widths)
            && spatial(&members, b, median(widths.into_iter().flatten().collect()))
        {
            splits.push((i, marker, body));
            next += 1
        }
    }
    for (i, m, b) in splits.into_iter().rev() {
        lines[i] = m;
        lines.insert(i + 1, b);
    }
    Ok(())
}
