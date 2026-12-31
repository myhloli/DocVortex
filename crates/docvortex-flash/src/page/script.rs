//! 只在正文中存在唯一匹配空槽时接回脚标。跨行接缝保留两端文本以供后续段落校验。
use super::*;
use lines::Row;
pub(crate) type Seams = BTreeMap<(i64, String, i64, String), Item>;
/// 同一小写因子以正文大小在右侧重复出现时，非斜体大写字母也可作为脚标宿主。
fn normal_factor(lines: &[Item], i: usize, base: &Item, y: f64) -> bool {
    let h = base.effective_height;
    lines.iter().enumerate().any(|(j, v)| {
        i != j
            && v.angle == 0
            && v.text == lines[i].text
            && (0.0..=3. * h).contains(&(v.bbox[0] - base.bbox[2]))
            && (v.effective_height - h).abs() < 0.12 * h
            && v.chars
                .first()
                .and_then(|c| c.origin)
                .is_some_and(|p| (p[1] - y).abs() < 0.1 * h)
    })
}
/// 只有基线偏移、缩放和原文都吻合时才接受空槽；多解时保持原样。
fn slot(lines: &[Item], i: usize) -> Option<(usize, usize)> {
    let small = &lines[i];
    let glyph = &small.chars[0];
    let y = glyph.origin?[1];
    if glyph.char_idx >= u32::MAX as usize || glyph.text != small.text {
        return None;
    }
    let mut found = None;
    for (j, l) in lines.iter().enumerate() {
        let h = l.effective_height;
        if l.angle != 0
            || l.semantic_type.is_some()
            || l.formula_candidate_only
            || h == 0.
            || l.bbox[0] >= small.bbox[0]
            || small.bbox[0] >= l.bbox[2]
            || l.bbox[1] >= y
            || y >= l.bbox[3]
            || !(0.45..=0.78).contains(&(small.effective_height / h))
        {
            continue;
        }
        let blank = |c: &Char| !c.text.is_empty() && c.text.chars().all(ucd::is_space);
        for (k, w) in l.chars.windows(3).enumerate() {
            let c = &w[0];
            let Some(origin) = c.origin else { continue };
            if c.text.chars().count() != 1
                || !c.text.chars().all(ucd::is_alpha)
                || k > 0 && !blank(&l.chars[k - 1])
                || !blank(&w[1])
                || !(0.0..=1.0).contains(&(small.bbox[0] - c.bbox[2]))
                || small.bbox[2] > w[2].bbox[0]
                || !(0.18..=0.6).contains(&((y - origin[1]).abs() / h))
            {
                continue;
            }
            if c.font.flags & 64 == 0
                && !(c.text.chars().all(ucd::is_upper) && normal_factor(lines, i, l, origin[1]))
            {
                continue;
            }
            if resplit::cleaned(&l.chars) == l.text && found.replace((j, k + 1)).is_some() {
                return None;
            }
        }
    }
    found
}
/// 在原空白前插入独立脚标，同时保留常规因子及所有字形编号。
pub(crate) fn interior(lines: &mut Vec<Item>, size: Size) -> Result<()> {
    let singles = lines
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            (l.angle == 0
                && l.semantic_type.is_none()
                && l.chars.len() == 1
                && l.text.chars().count() == 1
                && l.text.chars().all(ucd::is_alpha))
            .then_some(i)
        })
        .collect::<Vec<_>>();
    let mut consumed = HashSet::new();
    for i in singles {
        let Some((j, k)) = slot(lines, i) else {
            continue;
        };
        let c = lines[i].chars[0].clone();
        let bounds = lines[i].bbox;
        let ink = lines[i].ink_bbox;
        let base = &mut lines[j];
        if base.chars.iter().any(|g| g.char_idx == c.char_idx) {
            continue;
        }
        let role = if c.origin.unwrap()[1] > base.chars[k - 1].origin.unwrap()[1] {
            ScriptRole::Sub
        } else {
            ScriptRole::Sup
        };
        base.interior_scripts.push((c.char_idx, role));
        base.chars.insert(k, c);
        base.text = resplit::cleaned(&base.chars);
        base.bbox = geo::union_pair(base.bbox, bounds);
        if let (Some(a), Some(b)) = (base.ink_bbox, ink) {
            base.ink_bbox = Some(geo::union_pair(a, b))
        }
        base.fill(size)?;
        consumed.insert(i);
    }
    let mut i = 0;
    lines.retain(|_| {
        i += 1;
        !consumed.contains(&(i - 1))
    });
    Ok(())
}
/// 交叠部分左端全为上标、右端全为下标时才存在能够闭合的文字接缝。
fn layer(l: &Item, start: f64, end: f64, upper: bool, h: f64) -> bool {
    let mut any = false;
    for c in &l.chars {
        let Some([x, y]) = c.origin else { continue };
        if c.text.trim_matches(ucd::is_space).is_empty() || x < start - 0.1 || x >= end {
            continue;
        }
        let delta = y - l.baseline.unwrap();
        if upper && delta >= -0.18 * h || !upper && delta <= 0.18 * h {
            return false;
        }
        any = true;
    }
    any
}
/// 记录两端精确文本和行号，确保后续内容变化后不会套用旧的紧接关系。
pub(crate) fn seams(lines: &[Item], size: Size) -> Result<Seams> {
    let mut eligible = lines
        .iter()
        .filter(|l| {
            l.angle == 0
                && l.baseline.is_some()
                && l.semantic_type.is_none()
                && !l.formula_candidate_only
        })
        .collect::<Vec<_>>();
    eligible.sort_by(|a, b| a.baseline.unwrap().total_cmp(&b.baseline.unwrap()));
    let mut out = Seams::new();
    for (i, &a) in eligible.iter().enumerate() {
        for &b in &eligible[i + 1..] {
            let delta = b.baseline.unwrap() - a.baseline.unwrap();
            if delta > 2. {
                break;
            }
            let (l, r) = if a.bbox[0] <= b.bbox[0] {
                (a, b)
            } else {
                (b, a)
            };
            let h = l.effective_height.max(r.effective_height);
            let start = r.bbox[0];
            let end = l.bbox[2];
            if delta >= 0.12 * h || end - start <= 0.1 * h || end - start >= 2. * h {
                continue;
            }
            if re!(r"\b[A-Za-z]{3,}\b").find_iter(&l.text).count() < 3
                || re!(r"[A-Za-z]{2,}").find_iter(&r.text).count() < 2
                || !re!(r"\b[A-Za-z]{4,}\b").is_match(&r.text)
            {
                continue;
            }
            if layer(l, start, end, true, h) && layer(r, start, end, false, h) {
                let key = (
                    l.source_index,
                    l.text.clone(),
                    r.source_index,
                    r.text.clone(),
                );
                out.insert(
                    key,
                    lines::merge::join(&[Row::at(0, l, size), Row::at(1, r, size)], size)?,
                );
            }
        }
    }
    Ok(out)
}
