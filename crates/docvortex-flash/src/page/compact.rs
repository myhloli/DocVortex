//! 释放原字形之前冻结后续公式、标题、脚注、读序和诊断所需的排版证据。
use super::*;
/// 提取首段可见的数字上标，必须同时有较小字号或墨迹高度及足够基线抬升。
pub(crate) fn superscript(l: &Item) -> bool {
    if l.angle != 0 {
        return false;
    }
    let visible = l
        .chars
        .iter()
        .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty())
        .collect::<Vec<_>>();
    let n = visible
        .iter()
        .take_while(|c| c.text.chars().all(ucd::is_digit))
        .count();
    if !(1..=3).contains(&n) || visible.len() < n + 3 {
        return false;
    }
    let prefix = &visible[..n];
    let body = &visible[n..(n + 8).min(visible.len())];
    let height = |g: &[&Char]| median(g.iter().map(|c| c.bbox[3] - c.bbox[1]).collect());
    let size = |g: &[&Char]| median(g.iter().map(|c| c.font.size).collect());
    let y = |g: &[&Char]| {
        let values = g
            .iter()
            .filter_map(|c| c.origin.map(|p| p[1]))
            .collect::<Vec<_>>();
        (!values.is_empty()).then(|| median(values))
    };
    let h = height(body);
    h > 0.
        && (size(body) > 0. && size(prefix) <= 0.82 * size(body) || height(prefix) <= 0.75 * h)
        && y(body)
            .zip(y(prefix))
            .is_some_and(|(a, b)| a - b >= 0.15 * h)
}
/// 悬挂标题按编号后首个字形判断左缘，缺乏可靠编号时保留整行左缘。
pub(crate) fn label(l: &Item) -> f64 {
    if let Some(x) = l.native_title_label_left {
        return x;
    }
    if re!(r"^\d+(?:\.\d+)*\s+[\p{L}\p{Nl}\p{No}]").is_match(&l.text)
        && let Some(c) = l
            .chars
            .iter()
            .find(|c| !c.text.is_empty() && c.text.chars().all(ucd::is_alpha))
    {
        return c.bbox[0];
    }
    if re!(r"^(?:[A-Za-z]|\d{1,2})[.)]\s+").is_match(&l.text)
        && let Some(c) = l
            .chars
            .iter()
            .skip_while(|c| !matches!(c.text.as_str(), "." | ")"))
            .skip(1)
            .find(|c| !c.text.trim_matches(ucd::is_space).is_empty())
    {
        return c.bbox[0];
    }
    l.bbox[0]
}
/// 粗体题名的短尾和紧跟的普通正文可分开测量，保留两段各自的实际边界。
pub(crate) fn freeze(l: &mut Item, size: Size) -> Result<()> {
    l.native_title_label_left = Some(label(l));
    let n = l.chars.iter().take_while(|c| c.font.weight >= 600).count();
    if n == 0 || n == l.chars.len() {
        return Ok(());
    }
    let (prefix, rest) = l.chars.split_at(n);
    let text = |chars: &[Char]| {
        chars
            .iter()
            .map(|c| c.text.as_str())
            .collect::<String>()
            .trim_matches(ucd::is_space)
            .to_owned()
    };
    let title = text(prefix);
    let body = text(rest);
    if !(1..=3).contains(&title.split_whitespace().count())
        || !title.ends_with(['.', ':', '。', '：'])
        || body.split_whitespace().count() < 4
        || rest
            .iter()
            .any(|c| !c.text.trim_matches(ucd::is_space).is_empty() && c.font.weight > 500)
    {
        return Ok(());
    }
    let build = |t: String, cs: &[Char]| -> Result<Item> {
        let b = union(
            cs.iter()
                .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty())
                .map(|c| c.bbox.0),
        )
        .unwrap();
        let mut part = Item {
            text: t,
            bbox: b,
            source_bbox: Some(b),
            ink_bbox: None,
            wrapped_title_parts: None,
            chars: cs.to_vec(),
            ..l.clone()
        };
        part.refresh_marker();
        part.fill(size)?;
        if !l.layout_glyph_ranges.is_empty() {
            part.layout_glyph_ranges = tagged::ranges(cs.iter().filter_map(tagged::glyph))
        }
        part.chars = Vec::new();
        Ok(part)
    };
    l.wrapped_title_parts = Some(Box::new([build(title, prefix)?, build(body, rest)?]));
    Ok(())
}
/// 面向正文和备用行共用同一套压缩规则，保留原始字形区间而不持有 PDF 页面。
pub(crate) fn run<'a>(
    lines: impl IntoIterator<Item = &'a mut Item>,
    size: Size,
    layout: bool,
) -> Result<()> {
    let lines = lines.into_iter().collect::<Vec<_>>();
    let next = lines
        .iter()
        .map(|l| {
            (
                l.source_index,
                l.text.chars().next().is_some_and(ucd::is_lower),
            )
        })
        .collect::<HashMap<_, _>>();
    for l in lines {
        let mut cjk = l
            .chars
            .iter()
            .filter(|c| {
                c.text.chars().count() == 1
                    && matches!(c.text.chars().next(), Some('\u{4e00}'..='\u{9fff}'))
            })
            .peekable();
        if let Some(c) = cjk.peek() {
            let font = &c.font;
            l.native_cjk_style = Some((
                font.name.clone(),
                font.flags,
                f64::from(font.weight),
                median(cjk.map(|c| c.bbox[3] - c.bbox[1]).collect()),
            ))
        }
        l.median_glyph_width = l.glyph_width(size)?;
        l.starts_lowercase = l
            .text
            .trim_start_matches(ucd::is_space)
            .chars()
            .next()
            .is_some_and(ucd::is_lower);
        let visible = l
            .chars
            .iter()
            .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty());
        let ids = visible
            .clone()
            .filter(|c| c.char_idx < u32::MAX as usize && c.is_generated != Some(true))
            .map(|c| c.char_idx)
            .collect::<Vec<_>>();
        if !ids.is_empty() {
            l.paint_samples = vec![ids[0], ids[ids.len() / 2], *ids.last().unwrap()]
        }
        l.footnote_marker_start |= superscript(l);
        l.native_math_words = formula::math_words(l);
        if layout {
            l.layout_glyph_ranges = tagged::ranges(l.chars.iter().filter_map(tagged::glyph))
        }
        if !l.chars.is_empty() && l.angle == 0 {
            let font =
                |c: &Char| (!c.font.name.is_empty()).then(|| (c.font.name.clone(), c.font.flags));
            l.edge_fonts = (
                visible.clone().next().and_then(font),
                visible.into_iter().next_back().and_then(font),
            )
        }
        let prefix = re!(
            r"(?i)^(?:Theorem|Example|Lemma|Definition|Remark)\s+(?:[A-Z]\.)?\d+(?:\.\d+)*\.\s+"
        )
        .find(&l.text)
        .filter(|m| m.end() < l.text.len());
        l.numbered_run_in_lead = prefix.is_some();
        if let Some(m) = prefix {
            l.two_line_run_in_candidate = next.get(&(l.source_index + 1)) == Some(&true)
                && !l
                    .text
                    .trim_end_matches(ucd::is_space)
                    .ends_with(['.', '!', '?', ':', ';'])
                && re!(r"\b[A-Za-z]{2,}\b")
                    .find_iter(&l.text[m.end()..])
                    .count()
                    >= 4
        }
        freeze(l, size)?;
        l.chars = Vec::new()
    }
    Ok(())
}
