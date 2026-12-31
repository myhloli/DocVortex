//! 浅色数字噪声要同时满足正文嵌套关系、字形填色和对照行亮度条件。
use super::*;
use docvortex_core::rule_text::{NoiseLine, numeric_noise_candidates};
/// 准备字体和字符特征，保留来源中不存在字体签名的独立类别。
fn records(lines: &[Item]) -> Vec<NoiseLine> {
    static DIGITS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,3}$").unwrap());
    static LETTERS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z]{2,}").unwrap());
    static INDEX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*\d{1,2}[.)、]\s*[A-Za-z\u{3400}-\u{9fff}]").unwrap());
    let mut groups = HashMap::new();
    let eligible = |l: &Item| {
        l.angle == 0
            && l.semantic_type.is_none()
            && l.font_signature.is_some()
            && l.effective_height > 0.
    };
    if !lines
        .iter()
        .any(|l| eligible(l) && DIGITS.is_match(l.text.trim_matches(ucd::is_space)))
    {
        return vec![];
    }
    lines
        .iter()
        .map(|l| {
            let n = groups.len();
            let id = *groups.entry(&l.font_signature).or_insert(n);
            let en = LETTERS.find_iter(&l.text).count();
            let zh = l
                .text
                .chars()
                .filter(|&v| matches!(v, '\u{3400}'..='\u{9fff}'))
                .count();
            let digit = DIGITS.is_match(l.text.trim_matches(ucd::is_space));
            (
                l.bbox,
                l.effective_height,
                l.angle == 0,
                l.font_signature.is_some(),
                id,
                digit,
                en + zh >= 5,
                en >= 5 || zh >= 12,
                INDEX.is_match(&l.text),
                digit && eligible(l),
            )
        })
        .collect()
}
/// 仅采样有可见文字的字形。
fn visible(l: &Item) -> impl Iterator<Item = usize> + '_ {
    l.chars
        .iter()
        .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty())
        .map(|c| c.char_idx)
}
/// 对比页内正文颜色；笔画或裁剪渲染的对象不会由颜色读取器返回。
pub(super) fn exclude(doc: &PdfDocument, s: &mut Source, visual: &[Box4]) -> Result<()> {
    let candidates = numeric_noise_candidates(&records(&s.lines), visual);
    if candidates.is_empty() {
        return Ok(());
    }
    let mut indices = candidates
        .iter()
        .flat_map(|(i, peers)| std::iter::once(i).chain(peers))
        .flat_map(|&i| visible(&s.lines[i]))
        .collect::<Vec<_>>();
    indices.sort_unstable();
    indices.dedup();
    let colors = doc.page_text_paint(s.page_index, &indices)?;
    let mut excluded = HashSet::new();
    for (i, peers) in candidates {
        let line = &s.lines[i];
        let mut found = false;
        if !visible(line).all(|k| {
            found = true;
            colors.get(&k).is_some_and(|&[r, g, b, a]| {
                let lo = r.min(g).min(b);
                let hi = r.max(g).max(b);
                a > 0 && lo >= 170 && hi <= 225 && hi - lo <= 35
            })
        }) || !found
        {
            continue;
        }
        let (mut total, mut dark, mut light) = (0, 0, 0);
        for [r, g, b, a] in peers
            .iter()
            .flat_map(|&i| visible(&s.lines[i]))
            .filter_map(|k| colors.get(&k).copied())
        {
            if a == 0 {
                continue;
            }
            total += 1;
            if 0.2126 * r as f64 + 0.7152 * g as f64 + 0.0722 * b as f64 <= 120. {
                dark += 1
            }
            if r.min(g).min(b) >= 245 {
                light += 1
            }
        }
        if total > 0 && dark.max(light) * 5 >= total * 4 {
            excluded.insert(line.source_index);
        }
    }
    if !excluded.is_empty() {
        let mut removed = HashSet::new();
        s.lines.retain(|l| {
            if excluded.contains(&l.source_index) {
                removed.extend(l.chars.iter().map(|c| c.char_idx));
                false
            } else {
                true
            }
        });
        s.chars.retain(|c| !removed.contains(&c.char_idx));
    }
    Ok(())
}
