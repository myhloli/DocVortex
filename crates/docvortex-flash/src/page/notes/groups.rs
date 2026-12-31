//! 无线脚注、图示编号和行边编号补全。编号必须能追溯到正文上标或具有可区分的排版。
use super::*;
/// 从正文的较小、抬升的数字簇收集真正上标引用，只保留一至三位。
fn references<'a>(lines: impl Iterator<Item = &'a Item>) -> HashSet<String> {
    let mut out = HashSet::new();
    for l in lines {
        let visible = l
            .chars
            .iter()
            .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty() && c.origin.is_some())
            .collect::<Vec<_>>();
        if visible.len() < 4 {
            continue;
        }
        let h = median(visible.iter().map(|c| height(c.bbox.0)).collect());
        let y = median(visible.iter().map(|c| c.origin.unwrap()[1]).collect());
        let mut word = String::new();
        for c in visible {
            if c.text.chars().all(ucd::is_digit)
                && height(c.bbox.0) <= 0.82 * h
                && y - c.origin.unwrap()[1] >= 0.15 * h
            {
                word.push_str(&c.text)
            } else {
                if (1..=3).contains(&word.chars().count()) {
                    out.insert(std::mem::take(&mut word));
                }
                word.clear()
            }
        }
        if (1..=3).contains(&word.chars().count()) {
            out.insert(word);
        }
    }
    out
}
/// 脚注编号可使用本地十进制字形。
fn number(t: &str) -> u32 {
    t.chars()
        .fold(0, |a, c| 10 * a + ucd::decimal_value(c).unwrap_or_default())
}
/// 图表下方的连续注释由正文引用触发，后续编号必须逐一递增。
pub(super) fn chart(
    rows: &[Row],
    images: &[Box4],
    refs: &[Item],
    available: &[Item],
    [w, h]: Size,
) -> Vec<Ids> {
    let pattern = re!(r"^\s*(\d{1,3})[.)]?\s+\S");
    let mut source = None;
    let mut groups = vec![];
    let mut used = Ids::new();
    for (i, &a) in rows.iter().enumerate() {
        let Some(m) = pattern.captures(&a.line.text) else {
            continue;
        };
        let em = a.h;
        if used.contains(&a.line.source_index)
            || a.b[1] < 0.7 * h
            || a.line.dominant_font_weight.unwrap_or(400.) >= 600.
            || !images.iter().any(|&b| {
                height(b) >= 8. * em
                    && width(b) >= 0.2 * w
                    && (0.8 * em..=12. * em).contains(&(a.b[1] - b[3]))
                    && axis_overlap(a.b, b, 0, true) >= 0.6
            })
        {
            continue;
        }
        let values = source.get_or_insert_with(|| {
            if refs.is_empty() {
                references(available.iter().filter(|l| l.semantic_type.is_none()))
            } else {
                references(refs.iter())
            }
        });
        if !values.contains(&m[1]) {
            continue;
        }
        let mut members = Ids::from([a.line.source_index]);
        let mut prev = a;
        let mut n = number(&m[1]);
        for &r in &rows[i + 1..] {
            if axis_overlap(a.b, r.b, 0, true) < 0.3 {
                continue;
            }
            if !(0.85 * em..=1.15 * em).contains(&r.h)
                || r.line.font_signature != a.line.font_signature
                || (r.b[0] - a.b[0]).abs() > 0.4 * em
                || prev.gap(r) > 1.5 * em
            {
                break;
            }
            if let Some(next) = pattern.captures(&r.line.text) {
                if number(&next[1]) != n + 1 {
                    break;
                }
                used.extend(&members);
                groups.push(std::mem::take(&mut members));
                n += 1;
            }
            members.insert(r.line.source_index);
            prev = r;
        }
        used.extend(&members);
        groups.push(members);
    }
    groups
}
/// 无横线编号注必须位于页面下部，前面有正文且间距明显，普通字号须再找上标锚点。
pub(crate) fn numbered(rows: &[Row], [w, h]: Size) -> Vec<Ids> {
    let pattern = re!(r"^\s*(\d{1,3})[.)]\s+\S");
    let mut refs = None;
    let mut groups = vec![];
    let mut used = Ids::new();
    for (i, &a) in rows.iter().enumerate() {
        if used.contains(&a.line.source_index)
            || a.b[1] < 0.7 * h
            || a.line.dominant_font_weight.unwrap_or(400.) >= 600.
        {
            continue;
        }
        let Some(m) = pattern.captures(&a.line.text) else {
            continue;
        };
        let above = rows[..i]
            .iter()
            .copied()
            .filter(|r| {
                cy(r.b) <= cy(a.b) - 0.5 * a.h
                    && r.width() >= 0.25 * w
                    && axis_overlap(r.b, a.b, 0, true) >= 0.3
            })
            .collect::<Vec<_>>();
        if above.len() < 3 {
            continue;
        }
        let body = median(above.iter().map(|r| r.h).collect());
        let gap = above
            .iter()
            .min_by(|l, r| cy(r.b).total_cmp(&cy(l.b)))
            .unwrap()
            .gap(a);
        let left = median(above.iter().map(|r| r.b[0]).collect());
        let small = a.h <= 0.9 * body && gap >= 0.75 * body;
        let spanning = a.width() >= 0.65 * w
            && a.h <= 1.25 * body
            && gap >= 2. * body
            && left - a.b[0] >= 0.5 * body;
        if !small
            && (!spanning
                || !refs
                    .get_or_insert_with(|| references(rows.iter().map(|r| r.line)))
                    .contains(&m[1]))
        {
            continue;
        }
        let mut members = Ids::from([a.line.source_index]);
        let mut prev = a;
        for &r in &rows[i + 1..] {
            if r.b[1] < a.b[1] || axis_overlap(a.b, r.b, 0, true) < 0.3 {
                continue;
            }
            let gap = prev.gap(r);
            if pattern.is_match(&r.line.text)
                || r.h > 1.15 * a.h
                || gap > 1.5 * a.h
                || !(a.b[0] - 0.4 * a.h..=a.b[0] + 2. * a.h).contains(&r.b[0])
                || r.b[1] >= 0.92 * h
                    && r.width() <= 0.55 * a.width()
                    && r.h <= 0.95 * a.h
                    && gap >= 0.25 * a.h
            {
                break;
            }
            members.insert(r.line.source_index);
            prev = r;
        }
        used.extend(&members);
        groups.push(members);
    }
    groups
}
/// 以共享来源为依据合并重复候选，最后再补上靠近左边的短标记。
pub(super) fn merged(groups: Vec<Ids>, rows: &[Row], em: f64) -> Vec<Ids> {
    let mut out: Vec<Ids> = vec![];
    for mut ids in groups {
        let mut i = 0;
        while i < out.len() {
            if ids.is_disjoint(&out[i]) {
                i += 1
            } else {
                ids.extend(out.remove(i));
                i = 0
            }
        }
        out.push(ids)
    }
    out.sort_by_key(|g| g.first().copied());
    for group in &mut out {
        let Some(b) = union(
            rows.iter()
                .filter(|r| group.contains(&r.line.source_index))
                .map(|r| r.b),
        ) else {
            continue;
        };
        for r in rows {
            if r.width() <= 1.5 * em
                && (b[0] - 2. * em..=b[0]).contains(&r.b[0])
                && r.b[2] <= b[0] + 0.5 * em
                && (b[1] - em..=b[3] + em).contains(&cy(r.b))
            {
                group.insert(r.line.source_index);
            }
        }
    }
    out
}
