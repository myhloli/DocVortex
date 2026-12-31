//! 编号表题所支持的规则稀疏表、跨候选合并和表尾正文裁剪。
use super::*;

/// 候选以首项为基底，合并后只替换与区域、成员和附属注释相关的字段。
fn joined(group: &[&Candidate], b: Box4, ids: BTreeSet<i64>, include_notes: bool) -> Candidate {
    let mut c = group[0].clone();
    c.local_bbox = b;
    c.core_bbox = Some(b);
    c.line_indices = ids;
    c.annotations = group
        .iter()
        .flat_map(|v| v.annotations.iter().cloned())
        .collect();
    c.bbox = if include_notes { outer(&c, b) } else { b };
    c
}
/// 核心区变动后重新包住所有注释。
fn outer(c: &Candidate, b: Box4) -> Box4 {
    c.annotations
        .iter()
        .fold(b, |b, a| geo::union_pair(b, a.bbox))
}
/// 同一表题向上连通至少六条等宽横线，且范围内不存在长正文时，合并横线中的候选。
fn sparse(s: &Source, cs: &mut Vec<Candidate>, titles: &[&Item], em: f64) {
    static WORD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[A-Za-z]{3,}|[\u3400-\u9fff]").unwrap());
    let mut rules = s
        .drawings
        .iter()
        .filter(|d| d.orientation == Orientation::Horizontal)
        .map(|d| d.bbox)
        .collect::<Vec<_>>();
    if rules.len() < 6 {
        return;
    }
    rules.sort_by(|a, b| a[1].total_cmp(&b[1]));
    for &t in titles {
        let seeds = cs
            .iter()
            .filter(|c| {
                c.angle == 0
                    && c.bbox[3] < t.bbox[1]
                    && geo::axis_overlap(c.bbox, t.bbox, 0, true) >= 0.8
            })
            .map(|c| c.bbox)
            .collect::<Vec<_>>();
        for seed in seeds {
            let floor = titles
                .iter()
                .filter(|l| {
                    l.bbox[3] < t.bbox[1] && geo::axis_overlap(l.bbox, seed, 0, true) >= 0.8
                })
                .map(|l| l.bbox[3])
                .max_by(f64::total_cmp)
                .unwrap_or(0.);
            let aligned = |b: Box4| (b[0] - seed[0]).abs() <= em && (b[2] - seed[2]).abs() <= em;
            let mut chain: Vec<Box4> = vec![];
            for &b in rules
                .iter()
                .rev()
                .filter(|&&b| aligned(b) && floor < b[1] && b[1] < t.bbox[1])
            {
                if chain.last().is_some_and(|p| p[1] - b[3] > 5. * em) {
                    break;
                }
                chain.push(b)
            }
            if chain.len() < 6 || t.bbox[1] - chain[0][3] > 2. * em {
                continue;
            }
            let b = union(chain).unwrap();
            let belongs = |c: &Candidate| {
                c.angle == 0 && aligned(c.bbox) && geo::overlap(c.bbox, b, false) >= 0.9
            };
            let group = cs.iter().filter(|c| belongs(c)).collect::<Vec<_>>();
            if group.len() < 2 {
                continue;
            }
            let rows = s
                .lines
                .iter()
                .filter(|l| l.angle == 0 && geo::contains(b, geo::center(l.bbox)))
                .collect::<Vec<_>>();
            if rows.iter().any(|l| {
                !matches!(l.semantic_type.as_deref(), None | Some("header" | "footer"))
                    || l.bbox[0] < b[0] - 0.25 * em
                    || l.bbox[2] > b[2] + 0.25 * em
                    || width(l.bbox) >= 0.85 * width(seed)
                        && WORD.find_iter(&l.text).take(8).count() == 8
            }) {
                continue;
            }
            let combined = joined(
                &group,
                b,
                rows.iter().map(|l| l.source_index).collect(),
                false,
            );
            cs.retain(|c| !belongs(c));
            cs.push(combined)
        }
    }
}
/// 同列候选之间允许小的竖直间隙，横跨其间的表题阻止合并。
fn adjacent(c: &Candidate, d: &Candidate, titles: &[&Item], em: f64) -> bool {
    if c.angle != 0 || d.angle != 0 {
        return false;
    }
    let a = c.core_bbox.unwrap_or(c.local_bbox);
    let b = d.core_bbox.unwrap_or(d.local_bbox);
    (a[0] - b[0]).abs() <= em
        && (a[2] - b[2]).abs() <= em
        && (a[1] - b[3]).max(b[1] - a[3]) <= 1.5 * em
        && !titles.iter().any(|t| {
            (a[3].min(b[3])..=a[1].max(b[1])).contains(&t.bbox[1])
                && geo::axis_overlap(t.bbox, a, 0, true) >= 0.5
        })
}
/// 表体上方最多接回三层分栏或斜体分组行，再用匹配的横线恢复真实外缘。
fn enlarge(s: &Source, group: &[&Candidate], titles: &[&Item], mut b: Box4, em: f64) -> Candidate {
    let claimed = group
        .iter()
        .flat_map(|c| &c.annotations)
        .flat_map(|a| a.line_indices.iter().copied())
        .collect::<BTreeSet<_>>();
    for _ in 0..3 {
        let mut header = s
            .lines
            .iter()
            .filter(|l| {
                l.angle == 0
                    && !claimed.contains(&l.source_index)
                    && !titles.iter().any(|t| std::ptr::eq(*t, *l))
                    && b[0] - em <= l.bbox[0]
                    && l.bbox[2] <= b[2] + em
                    && (0.0..=1.5 * em).contains(&(b[1] - l.bbox[3]))
            })
            .collect::<Vec<_>>();
        let Some(bottom) = header.iter().map(|l| l.bbox[3]).max_by(f64::total_cmp) else {
            break;
        };
        header.retain(|l| bottom - l.bbox[3] <= 0.5 * em);
        if !(spread(header.iter().map(|l| l.bbox[0])) > 2. * em
            || header.len() == 1
                && header[0]
                    .font_signature
                    .as_ref()
                    .is_some_and(|(_, flags)| flags & 64 != 0))
        {
            break;
        }
        b[1] = header
            .iter()
            .map(|l| l.bbox[1])
            .min_by(f64::total_cmp)
            .unwrap();
    }
    if let Some(r) = union(
        s.drawings
            .iter()
            .filter(|d| {
                d.orientation == Orientation::Horizontal
                    && (d.bbox[0] - b[0]).abs() <= em
                    && (d.bbox[2] - b[2]).abs() <= em
                    && (b[1] - em..=b[3] + 0.25 * em).contains(&d.bbox[1])
            })
            .map(|d| d.bbox),
    ) {
        b = geo::union_pair(b, r)
    }
    let ids = s
        .lines
        .iter()
        .filter(|l| {
            l.angle == 0
                && b[0] - 0.25 * em <= l.bbox[0]
                && l.bbox[2] <= b[2] + 0.25 * em
                && (b[1]..=b[3]).contains(&cy(l.bbox))
        })
        .map(|l| l.source_index)
        .collect();
    joined(group, b, ids, true)
}
/// 候选图按原始出现次序遍历；只在联合表体下方存在编号表题时接回其上部。
pub(super) fn groups(s: &Source, mut cs: Vec<Candidate>) -> Vec<Candidate> {
    static TITLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\s*(?:table|tab\.?|表)\s*(?:[A-Z][.]?)?\d+[.:：]").unwrap()
    });
    if cs.is_empty() {
        return cs;
    }
    let hs = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && l.effective_height > 0.)
        .map(|l| l.effective_height)
        .collect::<Vec<_>>();
    let em = if hs.is_empty() { 10. } else { median(hs) };
    let titles = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && TITLE.is_match(&l.text))
        .collect::<Vec<_>>();
    if !titles.is_empty() {
        sparse(s, &mut cs, &titles, em)
    }
    let mut pending = (0..cs.len()).collect::<BTreeSet<_>>();
    let mut out = vec![];
    while let Some(i) = pending.pop_first() {
        let mut group = vec![&cs[i]];
        let mut stack = vec![i];
        while let Some(j) = stack.pop() {
            pending.retain(|&k| {
                if adjacent(&cs[j], &cs[k], &titles, em) {
                    group.push(&cs[k]);
                    stack.push(k);
                    false
                } else {
                    true
                }
            })
        }
        let b = union(group.iter().map(|c| c.core_bbox.unwrap_or(c.local_bbox))).unwrap();
        if cs[i].angle == 0
            && titles.iter().any(|t| {
                (0.0..=4. * em).contains(&(t.bbox[1] - b[3]))
                    && geo::axis_overlap(t.bbox, b, 0, true) >= 0.8
            })
        {
            out.push(enlarge(s, &group, &titles, b, em))
        } else {
            out.extend(group.into_iter().cloned())
        }
    }
    out
}
/// 在多列数字连续出现后，若表尾混入字号更大的多段正文且无边线或表注证据，收回越界的行。
pub(super) fn trim(s: &Source, c: &mut Candidate) {
    static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[+\-−$€£¥\d.,()%‰\s]+$").unwrap());
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[A-Za-z]{2,}\b").unwrap());
    if c.angle != 0 {
        return;
    }
    let core = c.core_bbox.unwrap_or(c.local_bbox);
    let members = s
        .lines
        .iter()
        .filter(|l| {
            l.angle == 0
                && core[0] - 2. <= l.bbox[0]
                && l.bbox[2] <= core[2] + 2.
                && (core[1]..=core[3]).contains(&cy(l.bbox))
        })
        .collect::<Vec<_>>();
    let hs = members
        .iter()
        .map(|l| l.effective_height)
        .filter(|&v| v > 0.)
        .collect::<Vec<_>>();
    if hs.is_empty() {
        return;
    }
    let em = median(hs);
    let w = width(core);
    if w < 8. * em {
        return;
    }
    let data = center_rows(members.clone(), 0.45 * em)
        .into_iter()
        .filter(|r| {
            r.len() >= 2
                && spread(r.iter().map(|l| l.bbox[0])) >= 0.3 * w
                && r.iter()
                    .filter(|l| NUM.is_match(l.text.trim()))
                    .take(2)
                    .count()
                    == 2
        })
        .collect::<Vec<_>>();
    if data.len() < 3 {
        return;
    }
    let last = data
        .iter()
        .flatten()
        .map(|l| l.bbox[3])
        .max_by(f64::total_cmp)
        .unwrap();
    let body_em = median(data.iter().flatten().map(|l| l.effective_height).collect());
    let prose = members
        .iter()
        .copied()
        .filter(|l| {
            l.bbox[1] - last >= 0.65 * em
                && width(l.bbox) >= 0.8 * w
                && (l.bbox[0] - core[0]).abs() <= 0.5 * em
                && l.effective_height >= 1.08 * body_em
                && WORD.find_iter(&l.text).take(6).count() == 6
        })
        .collect::<Vec<_>>();
    if prose.len() < 2 {
        return;
    }
    let first = prose
        .into_iter()
        .min_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]))
        .unwrap();
    if notes::explicit(&first.text) {
        return;
    }
    let mut tail = members
        .into_iter()
        .filter(|l| l.bbox[1] >= first.bbox[1])
        .collect::<Vec<_>>();
    tail.sort_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]));
    if tail.len() < 3
        || !tail
            .windows(2)
            .any(|p| p[1].bbox[1] - p[0].bbox[3] >= 0.6 * em)
    {
        return;
    }
    let bottom = tail
        .iter()
        .map(|l| l.bbox[3])
        .max_by(f64::total_cmp)
        .unwrap();
    if s.drawings.iter().any(|d| match d.orientation {
        Orientation::Vertical => {
            (core[0] - em..=core[2] + em).contains(&cx(d.bbox))
                && d.bbox[1] <= first.bbox[3]
                && d.bbox[3] >= bottom - em
        }
        Orientation::Horizontal => {
            (first.bbox[1]..=bottom).contains(&d.bbox[1])
                && geo::axis_overlap(d.bbox, core, 0, true) >= 0.8
        }
    }) {
        return;
    }
    let b = [core[0], core[1], core[2], last + 0.25 * em];
    c.core_bbox = Some(b);
    c.local_bbox = b;
    c.bbox = outer(c, b);
    for l in tail {
        c.line_indices.remove(&l.source_index);
    }
}
