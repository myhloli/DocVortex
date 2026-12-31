//! 跨期金额表。只有年份、币种位置、金额轨道和小计线互相支持时才使用推断网格。
use super::*;
static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:18|19|20|21)\d{2}$").unwrap());
static AMOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:[+−-]?[$€£¥￥]?\(?[$€£¥￥]?[+−-]?\d+(?:[.,]\d+)*\)?[%‰]?|[-–—−])$").unwrap()
});
/// 年份、金额以及单独排版的币种都按无空白的文本判断。
fn compact(l: &Item) -> String {
    l.text.chars().filter(|&v| !ucd::is_space(v)).collect()
}
/// 至少两年，最多三年，方向一致且相邻差距不超过十年。
fn years(r: &Row, em: f64) -> Option<Vec<Box4>> {
    let mut out = vec![];
    let mut values = vec![];
    let mut label_end = f64::NEG_INFINITY;
    for p in &r.fragments {
        let text = compact(p.line);
        if YEAR.is_match(&text) {
            out.push(p.b);
            values.push(decimal(&text)? as i32)
        } else {
            label_end = label_end.max(p.b[2])
        }
    }
    if !(2..=3).contains(&out.len())
        || out.windows(2).any(|v| v[1][0] - v[0][2] < 2. * em)
        || label_end > out[0][0] - em
    {
        return None;
    }
    let direction = (values[1] - values[0]).signum();
    values
        .windows(2)
        .all(|v| (1..=10).contains(&((v[1] - v[0]) * direction)))
        .then_some(out)
}
/// 把可独立出现的货币符号并入同一列金额框，保留标签区与右端对齐的证据。
fn amounts(row: &Row, years: &[Box4], em: f64) -> Option<Vec<Box4>> {
    let left = years[0][0] - 4.5 * em;
    let mut labels = vec![];
    let mut symbols = vec![];
    let mut slots = vec![None; years.len()];
    for part in &row.fragments {
        let text = compact(part.line);
        let b = part.b;
        let currency = text
            .chars()
            .next_back()
            .is_some_and(|c| ucd::category(c) == "Sc");
        let value = AMOUNT.is_match(&text);
        if b[2] <= left {
            if value || currency {
                return None;
            }
            labels.push(part)
        } else if currency && text.chars().count() == 1 {
            symbols.push(b)
        } else if value {
            let i = years[1..]
                .iter()
                .filter(|v| b[2] > v[0] - 0.25 * em)
                .count();
            if slots[i].replace(b).is_some() {
                return None;
            }
        } else if b[2] < years[0][0] - em && !currency {
            labels.push(part)
        } else {
            return None;
        }
    }
    if !labels
        .iter()
        .any(|v| v.line.text.chars().any(ucd::is_alpha))
    {
        return None;
    }
    let mut values = slots.into_iter().collect::<Option<Vec<_>>>()?;
    let mut used = BTreeSet::new();
    for b in symbols {
        let i = values.iter().position(|v| v[0] >= b[2])?;
        if !used.insert(i) || values[i][0] - b[2] > 4.5 * em {
            return None;
        }
        values[i] = geo::union_pair(b, values[i])
    }
    let offsets = values
        .iter()
        .zip(years)
        .map(|(p, q)| p[2] - q[2])
        .collect::<Vec<_>>();
    if offsets.iter().any(|x| !(-3. * em..=4.5 * em).contains(x))
        || spread(offsets.into_iter()) > 0.8 * em
        || labels.iter().any(|v| v.b[2] + em >= values[0][0])
    {
        return None;
    }
    Some(values)
}
/// 合计金额各列上方都要有同一高度的横线，返回下方同样完整的边线。
fn totals(row: &Row, previous: &Row, values: &[Box4], rules: &[Box4], em: f64) -> Vec<Box4> {
    let local = rules
        .iter()
        .copied()
        .filter(|&p| previous.center < cy(p) && cy(p) <= row.center + 1.35 * em)
        .collect::<Vec<_>>();
    let mut supporting = local
        .iter()
        .copied()
        .filter(|&p| {
            values.iter().all(|b| {
                local.iter().any(|&q| {
                    (cy(p) - cy(q)).abs() <= 0.15 * em
                        && q[0] <= b[0] + 0.35 * em
                        && q[2] >= b[2] - 0.35 * em
                })
            })
        })
        .collect::<Vec<_>>();
    if !supporting.iter().any(|&p| cy(p) <= row.center - 0.25 * em) {
        return vec![];
    }
    supporting.retain(|&p| cy(p) >= row.center + 0.15 * em);
    supporting
}
/// 年份下一行同步出现对齐的货币符号和文字时，将单位行留在表头。
fn units(rows: &[Row], start: usize, years: &[Box4], em: f64) -> bool {
    let Some(next) = rows.get(start + 1) else {
        return false;
    };
    let v = next
        .fragments
        .iter()
        .filter(|f| f.b[2] >= years[0][0])
        .collect::<Vec<_>>();
    rows[start].bbox[3] + 0.8 * em >= next.bbox[1]
        && v.len() == years.len()
        && v.iter().zip(years).all(|(f, b)| {
            (f.b[2] - b[2]).abs() <= 0.45 * em
                && f.line.text.chars().any(|c| ucd::category(c) == "Sc")
                && f.line.text.chars().any(ucd::is_alpha)
        })
}
/// 向下搜集金额，允许最多三个仅有左侧说明的行，遇到下一组年份时终止。
fn body(rows: &[Row], start: usize, headers: &[Box4], em: f64) -> Vec<(usize, Vec<Box4>)> {
    let mut data: Vec<(usize, Vec<Box4>)> = vec![];
    let mut empty = 0;
    for i in start + 1..rows.len() {
        let row = &rows[i];
        if row.bbox[1] - rows[i - 1].bbox[3] > 2.15 * em || years(row, em).is_some() {
            break;
        }
        if let Some(values) = amounts(row, headers, em) {
            if !data.is_empty()
                && values
                    .iter()
                    .zip(&data[0].1)
                    .any(|(a, b)| (a[2] - b[2]).abs() > 0.65 * em)
            {
                break;
            }
            data.push((i, values));
            empty = 0;
        } else {
            if row.bbox[2] >= headers[0][0] - 0.5 * em || empty >= 3 {
                break;
            }
            empty += 1;
        }
    }
    data
}
/// 标签内未闭合括号和短缩进行归入上一逻辑行；返回真正需要绘制的行分界。
fn divisions(rows: &[Row], header: usize, data: BTreeSet<usize>, em: f64) -> Vec<f64> {
    let mut edges = vec![];
    for i in 1..rows.len() {
        let (p, r) = (&rows[i - 1], &rows[i]);
        if i > header && r.bbox[1] - p.bbox[3] <= 0.4 * em {
            let (a, b) = (p.fragments[0], r.fragments[0]);
            let t = &a.line.text;
            if t.matches('(').count() > t.matches(')').count() && b.line.text.contains(')')
                || !data.contains(&(i - 1))
                    && p.fragments.len() == 1
                    && !t.trim_end().ends_with([':', '：'])
                    && b.b[0] - a.b[0] >= 0.5 * em
                    && b.b[2] < a.b[2]
                    && r.center - p.center <= 1.35 * em
            {
                continue;
            }
        }
        edges.push((p.center + r.center) / 2.)
    }
    edges
}
/// 根据表头、独立币种和金额共同限定列线，并为跨两年的总标题留出合并单元格。
fn candidate(
    rows: &[Row],
    start: usize,
    years: &[Box4],
    rules: &[Box4],
    em: f64,
    trusted: &[Box4],
) -> Option<Candidate> {
    let header = start + usize::from(units(rows, start, years, em));
    let data = body(rows, header, years, em);
    if data.len() < 4 {
        return None;
    }
    let &(last, ref final_values) = data.last()?;
    let footer = totals(&rows[last], &rows[last - 1], final_values, rules, em);
    if footer.is_empty() {
        return None;
    }
    let amount_left = data.iter().map(|(_, v)| v[0][0]).min_by(f64::total_cmp)?;
    let label_right = rows[start..=last]
        .iter()
        .flat_map(|r| &r.fragments)
        .map(|f| f.b[2])
        .filter(|&v| v < amount_left)
        .max_by(f64::total_cmp)?;
    let mut cols = vec![(amount_left + label_right) / 2.];
    for (i, p) in years.windows(2).enumerate() {
        let l = data.iter().map(|v| v.1[i][2]).fold(p[0][2], f64::max);
        let r = data.iter().map(|v| v.1[i + 1][0]).fold(p[1][0], f64::min);
        if r - l < 0.4 * em {
            return None;
        }
        cols.push((l + r) / 2.)
    }
    let span = start > 0 && years.len() == 2 && {
        let p = &rows[start - 1];
        p.fragments.len() == 2
            && rows[start].bbox[1] - p.bbox[3] <= 0.65 * em
            && p.fragments[0].b[2] < cols[0]
            && cols[0] < p.fragments[1].b[0]
            && p.fragments[1].b[0] < cols[1]
            && cols[1] < p.bbox[2]
            && (p.fragments[1].b[0] - years[0][0]).abs() < em
    };
    let top = start - usize::from(span);
    let body = &rows[top..=last];
    let [l, y, r, z] = union(body.iter().map(|v| v.bbox))?;
    let table_top = trusted
        .iter()
        .copied()
        .chain(top.checked_sub(1).map(|j| rows[j].bbox))
        .filter(|p| p[0] <= l + em && l < p[2] && p[2] <= cols[0] && p[1] < y)
        .map(|p| p[3] + 0.03 * em)
        .filter(|&v| v < rows[top].center)
        .fold(y - 0.15 * em, f64::max);
    let mut b = [
        l - 0.15 * em,
        table_top,
        r + 0.15 * em,
        footer.iter().map(|p| p[3]).fold(z + 0.15 * em, f64::max),
    ];
    for &p in rules
        .iter()
        .filter(|&&p| (y - 0.6 * em..=rows[header].bbox[3] + 0.6 * em).contains(&cy(p)))
        .chain(&footer)
    {
        if p[0] <= l + 0.6 * em && p[2] >= r - 0.4 * em {
            b[0] = b[0].min(p[0]);
            b[2] = b[2].max(p[2])
        }
    }
    let mut ys = divisions(
        body,
        header - top,
        data.iter().map(|v| v.0 - top).collect(),
        em,
    );
    ys.insert(0, b[1]);
    ys.push(b[3]);
    cols.insert(0, b[0]);
    cols.push(b[2]);
    let mut axes = grid(b, &cols, &ys);
    if span {
        axes[2] = Axis::vertical(cols[2], ys[1], b[3])
    }
    Some(Candidate {
        line_indices: body.iter().flat_map(|v| v.indices()).collect(),
        inferred_grid: axes,
        inferred_grid_authoritative: true,
        preserve_inline_font_styles: true,
        verification: Some(Verification {
            verified_region_rows: ys.len() - 1,
            verified_period_columns: cols.len() - 1,
            ..Default::default()
        }),
        ..Candidate::horizontal(b, 125.)
    })
}
/// 被拆出的旧表格中，若存在成组金额行，则要求每一组都可由同页兄弟表格接管。
fn dependencies(
    c: &Candidate,
    old: &[Candidate],
    siblings: &[Candidate],
    rows: &[Row],
    s: &Source,
    em: f64,
) -> Option<Vec<Box4>> {
    let b = c.bbox;
    let mut deps = vec![];
    for prior in old.iter().chain(siblings) {
        let p = prior.core();
        if geo::overlap(b, p, true) < 0.5 {
            continue;
        }
        if !prior.annotations.is_empty() {
            return None;
        }
        if geo::overlap(p, b, false) >= 0.95 && height(b) > height(p) + 1.5 * em {
            continue;
        }
        if geo::overlap(b, p, false) < 0.75
            || !s.lines.iter().any(|l| {
                prior.line_indices.contains(&l.source_index)
                    && !(b[1]..=b[3]).contains(&cy(l.bbox))
                    && l.bbox[0] < b[0] + em
                    && l.bbox[2] > b[2] - 2. * em
                    && l.text.split_whitespace().count() >= 10
            })
        {
            return None;
        }
        let mut other = BTreeSet::new();
        for row in rows {
            let ids = row
                .fragments
                .iter()
                .filter(|f| {
                    prior.line_indices.contains(&f.line.source_index)
                        && !c.line_indices.contains(&f.line.source_index)
                        && AMOUNT.is_match(&compact(f.line))
                })
                .map(|f| f.line.source_index)
                .collect::<BTreeSet<_>>();
            if ids.len() >= 2 {
                other.extend(ids)
            }
        }
        let mut covered = BTreeSet::new();
        for item in siblings
            .iter()
            .filter(|v| !v.line_indices.is_disjoint(&other))
        {
            deps.push(item.bbox);
            covered.extend(item.line_indices.iter().copied())
        }
        if !other.is_subset(&covered) {
            return None;
        }
    }
    deps.sort_by(|a, b| a.partial_cmp(b).unwrap());
    deps.dedup();
    Some(deps)
}
/// 内部已有贯穿主要高度的列轨时采用普通有线表的判断。
fn ruled(s: &Source, b: Box4, em: f64) -> bool {
    let h = height(b).max(0.1);
    let xs = s
        .drawings
        .iter()
        .filter(|r| {
            r.orientation == Orientation::Vertical
                && height(r.bbox) >= 0.8 * h
                && (r.bbox[3].min(b[3]) - r.bbox[1].max(b[1])) / h >= 0.8
        })
        .map(|r| cx(r.bbox))
        .filter(|x| (b[0] - em..=b[2] + em).contains(x))
        .collect();
    rules::clusters(xs, 1f64.max(0.1 * em))
        .into_iter()
        .any(|x| b[0] + 0.5 * em < x && x < b[2] - 0.5 * em)
}
/// 优先检查年份和小计线数目，未满足基本条件时避免对整页重新聚行。
pub(super) fn detect(s: &Source, excluded: &[Box4], existing: &[Candidate]) -> Vec<Candidate> {
    let lines = s
        .lines
        .iter()
        .filter(|l| {
            l.angle == 0
                && l.semantic_type.is_none()
                && l.effective_height > 0.
                && !l.formula_candidate_only
        })
        .collect::<Vec<_>>();
    if lines
        .iter()
        .filter(|l| YEAR.is_match(&compact(l)))
        .take(2)
        .count()
        < 2
    {
        return vec![];
    }
    let em = line_em(&lines);
    let rules = s
        .drawings
        .iter()
        .filter(|r| r.orientation == Orientation::Horizontal && width(r.bbox) >= 2. * em)
        .map(|r| r.bbox)
        .collect::<Vec<_>>();
    if rules.len() < 2 {
        return vec![];
    }
    let rows = horizontal_rows(lines, s.size, em);
    let mut result = vec![];
    for (i, row) in rows.iter().enumerate() {
        if let Some(headers) = years(row, em)
            && let Some(mut c) = candidate(&rows, i, &headers, &rules, em, &s.snap.trusted)
            && !ruled(s, c.bbox, em)
            && !blocked(c.bbox, excluded, 0.5)
            && let Some(deps) = dependencies(&c, existing, &result, &rows, s, em)
        {
            c.verification
                .as_mut()
                .unwrap()
                .verified_period_dependencies = deps;
            result.push(c)
        }
    }
    result
}
