//! 对同一区域的规则草稿分别检查表间正文、窄表两侧的正文以及过宽的外壳。
use super::*;
use bands::Draft;
use docvortex_core::rule_text;
/// 至少六个字母才为正文提供证据。
fn letters(t: &str) -> bool {
    t.chars().filter(|&c| ucd::is_alpha(c)).take(6).count() >= 6
}
/// 中英文句末符号或冒号均可标记完整正文行。
fn ending(t: &str) -> bool {
    t.trim_end_matches(ucd::is_space)
        .ends_with(['.', '。', '!', '！', '?', '？', ':', '：'])
}
/// 复用原生规则的候选准入和文字冲突判断。这里直接传入唯一来源行号。
fn flags(s: &Source, ds: &[Draft], grids: &[Box4], bad: &mut HashSet<usize>) {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[A-Za-z]{2,}\b").unwrap());
    let (ids, ds0): (Vec<_>, Vec<_>) = ds
        .iter()
        .enumerate()
        .filter(|(_, d)| d.caption.is_none() && d.em > 0.)
        .map(|(i, d)| {
            let b = d.bounds();
            (i, (d.em, b[1], b[3], b, vec![]))
        })
        .unzip();
    if grids.is_empty() || ids.is_empty() {
        return;
    }
    let eligible = rule_text::prose_rule_eligible(&ds0, grids);
    let (ids, active): (Vec<_>, Vec<_>) = ids
        .into_iter()
        .zip(ds0)
        .zip(eligible)
        .filter_map(|((i, mut item), ok)| {
            if !ok {
                return None;
            }
            item.4 = ds[i].rows().flat_map(Row::indices).collect();
            Some((i, item))
        })
        .unzip();
    if active.is_empty() {
        return;
    }
    let rules = s
        .drawings
        .iter()
        .map(|r| (r.bbox, r.orientation == Orientation::Vertical))
        .collect::<Vec<_>>();
    let lines = s
        .lines
        .iter()
        .map(|l| {
            let accepts = l.angle == 0
                && !l.caption_start
                && !l.formula_candidate_only
                && l.semantic_type.as_deref().is_none_or(str::is_empty)
                && l.dominant_font_weight.unwrap_or(400.) < 600.
                && TOKEN.find_iter(&l.text).take(6).count() >= 6;
            (l.bbox, l.source_index, accepts)
        })
        .collect::<Vec<_>>();
    for (i, conflict) in ids.into_iter().zip(rule_text::prose_rule_conflicts(
        &active, grids, &rules, &lines,
    )) {
        if conflict {
            bad.insert(i);
        }
    }
}
/// 封闭网格之间要求两条完整正文；开放边界则要求有独立双栏的连续语句。
fn between(s: &Source, b: Box4, closed: bool) -> bool {
    static END: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"[。！？.!?][”’）)"]?\s*$"#).unwrap());
    if s.drawings.iter().any(|r| {
        r.orientation == Orientation::Vertical
            && (b[0]..=b[2]).contains(&cx(r.bbox))
            && r.bbox[1] <= b[1]
            && r.bbox[3] >= b[3]
    }) {
        return false;
    }
    let mut lines = s
        .lines
        .iter()
        .filter(|l| {
            l.angle == 0
                && cy(l.bbox) > b[1]
                && cy(l.bbox) < b[3]
                && (b[0]..=b[2]).contains(&cx(l.bbox))
        })
        .collect::<Vec<_>>();
    if closed {
        lines.retain(|l| {
            width(l.bbox) >= 0.3 * width(b)
                && !l.caption_start
                && !notes::explicit(&l.text)
                && letters(&l.text)
        });
        if lines.len() < 2 {
            return false;
        }
        let first = lines
            .iter()
            .min_by(|a, b| cy(a.bbox).total_cmp(&cy(b.bbox)))
            .unwrap();
        let last = lines
            .iter()
            .rev()
            .max_by(|a, b| cy(a.bbox).total_cmp(&cy(b.bbox)))
            .unwrap();
        return cy(last.bbox) - cy(first.bbox) > first.effective_height.max(last.effective_height)
            && lines.iter().any(|l| ending(&l.text));
    }
    if lines.len() < 6 {
        return false;
    }
    layout::evidence(lines, s.size, 0, &[])
        .lanes
        .iter()
        .filter(|l| {
            let w = l.right - l.left;
            w >= 0.23 * width(b)
                && l.rows
                    .iter()
                    .filter(|r| width(r.b) >= 0.85 * w)
                    .take(2)
                    .count()
                    >= 2
                && l.rows.iter().any(|r| END.is_match(&r.line.text))
        })
        .take(2)
        .count()
        >= 2
}
/// 找到题名或网格上方最近的独立底边，跨越正文带的宽草稿不得吞掉表间文字。
fn columns(s: &Source, ds: &[Draft], grids: &[Box4], bad: &mut HashSet<usize>) {
    let em = ds[0].em;
    let mut captions = HashMap::<*const Item, (Box4, f64)>::new();
    let mut ends = vec![];
    for d in ds {
        let b = d.boundary[0].bbox;
        ends.push(d.boundary[1].bbox);
        if let Some(c) = d.caption
            && (0.0..=em).contains(&(b[1] - c.bbox[3]))
        {
            let old = captions.entry(c).or_insert((b, c.bbox[1]));
            if b[1] < old.0[1] {
                old.0 = b
            }
        }
    }
    let regions = captions
        .into_values()
        .map(|(b, y)| (b, y, ends.as_slice(), false))
        .chain(
            grids
                .iter()
                .filter(|_| grids.len() > 1)
                .map(|&b| (b, b[1], grids, true)),
        );
    for (lower, bottom, upper, closed) in regions {
        let Some(&u) = upper
            .iter()
            .rev()
            .filter(|&&p| p[3] <= bottom && geo::axis_overlap(p, lower, 0, true) >= 0.8)
            .max_by(|a, b| a[3].total_cmp(&b[3]))
        else {
            continue;
        };
        let b = [u[0].max(lower[0]), u[3], u[2].min(lower[2]), bottom];
        if height(b) < 3. * em || width(b) < 0.8 * width(u).max(width(lower)) {
            continue;
        }
        let mut crosses = ds
            .iter()
            .enumerate()
            .filter_map(|(i, d)| {
                let [f, l] = d.boundary.map(|r| r.bbox);
                (f[1] <= u[3]
                    && l[3] >= lower[1]
                    && f[0].max(l[0]) <= b[0] + em
                    && f[2].min(l[2]) >= b[2] - em)
                    .then_some(i)
            })
            .peekable();
        if crosses.peek().is_some() && between(s, b, closed) {
            bad.extend(crosses)
        }
    }
}
/// 窄表已有独立框线、宽草稿没有外部竖轨且旁边存在连续正文时只保留窄表。
fn exterior(s: &Source, ds: &[Draft], grids: &[Box4], bad: &mut HashSet<usize>) {
    let em = ds[0].em;
    for &g in grids.iter().filter(|&&g| width(g) < 40f64.max(10. * em)) {
        for (i, d) in ds.iter().enumerate() {
            if bad.contains(&i) {
                continue;
            }
            let b = d.bounds();
            if width(b) < 2. * width(g)
                || geo::overlap(g, b, false) < 0.94
                || s.drawings.iter().any(|r| {
                    r.orientation == Orientation::Vertical
                        && (b[0] - em..=b[2] + em).contains(&cx(r.bbox))
                        && !(g[0] - em..=g[2] + em).contains(&cx(r.bbox))
                        && r.bbox[1] <= g[1] + em
                        && r.bbox[3] >= g[3] - em
                })
            {
                continue;
            }
            let mut min = f64::INFINITY;
            let mut max = f64::NEG_INFINITY;
            for l in &s.lines {
                let p = l.bbox;
                if l.angle == 0
                    && cy(p) > g[1]
                    && cy(p) < g[3]
                    && p[0] >= b[0] - em
                    && p[2] <= b[2] + em
                    && (p[2] <= g[0] || p[0] >= g[2])
                    && width(p) >= 4. * em
                    && letters(&l.text)
                    && ending(&l.text)
                {
                    min = min.min(cy(p));
                    max = max.max(cy(p))
                }
            }
            if max - min > em {
                bad.insert(i);
            }
        }
    }
}
/// 以多片段的正文来源分组；上下均包含真实段落的外框不应挤掉更紧凑的表格。
fn enclosing(s: &Source, ds: &[Draft]) -> HashSet<usize> {
    let mut bad = HashSet::new();
    if ds.len() < 2 {
        return bad;
    }
    let mut groups = HashMap::<BTreeSet<i64>, Vec<usize>>::new();
    for (i, d) in ds.iter().enumerate() {
        let ids = d
            .rows()
            .filter(|r| r.fragments.len() >= 2)
            .flat_map(Row::indices)
            .collect::<BTreeSet<_>>();
        if !ids.is_empty() {
            groups.entry(ids).or_default().push(i)
        }
    }
    let mut removed = vec![];
    for peers in groups.values().filter(|p| p.len() > 1) {
        for &i in peers {
            let d = &ds[i];
            let em = d.em;
            let b = d.bounds();
            for &j in peers {
                let core = ds[j].bounds();
                if b[1] + 2. * em >= core[1]
                    || core[1] >= core[3]
                    || core[3] >= b[3] - 2. * em
                    || b[0] > core[0] + em
                    || b[2] < core[2] - em
                    || (core[0] - b[0]).max(b[2] - core[2]) <= 2. * em
                {
                    continue;
                }
                if s.drawings.iter().any(|r| {
                    r.orientation == Orientation::Vertical
                        && (b[0] - em..=b[2] + em).contains(&cx(r.bbox))
                        && r.bbox[1] <= b[1] + em
                        && r.bbox[3] >= b[3] - em
                }) {
                    continue;
                }
                let (mut first, mut last) = (0, 0);
                for r in d.rows().filter(|r| {
                    r.fragments.len() == 1
                        && width(r.bbox) >= 0.45 * width(core)
                        && letters(&r.fragments[0].line.text)
                }) {
                    first += usize::from(r.bbox[3] < core[1] - em);
                    last += usize::from(r.bbox[1] > core[3] + em);
                }
                if first > 0 && last > 0 && first.max(last) >= 2 {
                    bad.insert(i);
                    removed.push(b);
                    break;
                }
            }
        }
    }
    if removed.is_empty() {
        return bad;
    }
    for peers in groups.values() {
        for &i in peers {
            let d = &ds[i];
            let b = d.bounds();
            if bad.contains(&i)
                || d.caption.is_some()
                || !removed.iter().any(|&p| {
                    geo::overlap(b, p, false) >= 0.99
                        || (b[1] - p[3]).abs() <= d.em && geo::axis_overlap(b, p, 0, true) >= 0.9
                })
            {
                continue;
            }
            for &j in peers {
                let body = &ds[j];
                let core = body.bounds();
                let Some(c) = body.caption else { continue };
                if b[1] >= core[1]
                    || b[0] != core[0]
                    || b[2..] != core[2..]
                    || d.indices.len() != body.indices.len() + 1
                {
                    continue;
                }
                let mut rows = d.rows();
                let first = rows.next().unwrap();
                if first.fragments.len() == 1
                    && first.fragments[0].line.source_index == c.source_index
                    && first.center < core[1]
                    && rows
                        .flat_map(Row::indices)
                        .eq(body.rows().flat_map(Row::indices))
                {
                    bad.insert(i);
                    break;
                }
            }
        }
    }
    bad
}
/// 只有水平方向的候选执行四组正文排除，其他方向保留横线与列证据。
pub(super) fn filter(s: &Source, ds: &mut Vec<Draft>, closed: &[Candidate]) {
    if ds.first().is_none_or(|d| d.angle != 0) {
        return;
    }
    let grids = closed.iter().map(Candidate::core).collect::<Vec<_>>();
    let mut bad = enclosing(s, ds);
    flags(s, ds, &grids, &mut bad);
    columns(s, ds, &grids, &mut bad);
    exterior(s, ds, &grids, &mut bad);
    let mut i = 0;
    ds.retain(|_| {
        i += 1;
        !bad.contains(&(i - 1))
    })
}
