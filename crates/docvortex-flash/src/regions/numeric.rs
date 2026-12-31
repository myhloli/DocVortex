//! 有年月列的财务表、带单位的指标表和无框数字列分别提出候选，再按覆盖率替换旧区域。
use super::*;
/// 从当前可见字形、路径和规则线构造区域识别所需的页面。
pub(super) fn page(s: &Source) -> PdfTablePage {
    PdfTablePage::parts(
        s.size,
        PdfPageTextGeometry::from_chars(s.chars.clone()),
        &s.drawings,
        &s.snap.paths,
    )
}
/// 共享精细单元格算法的数字列准入，几何和所有权通过后才生成候选。
pub(super) fn aligned(s: &Source, excluded: &[Box4]) -> Vec<Candidate> {
    if !table::possibly_numeric(&s.lines) {
        return vec![];
    }
    table::detect_aligned_numeric_tables(&page(s), &s.lines, excluded)
        .into_iter()
        .map(|r| Candidate {
            line_indices: r.line_indices,
            preserve_inline_font_styles: true,
            ..Candidate::horizontal(r.bbox, 120.)
        })
        .collect()
}
/// 紧邻横线的独立年份列要求递增，并且首列为短文字标签。
fn header(row: &[&Item], em: f64) -> bool {
    static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}[A-Za-z]?$").unwrap());
    static LABEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[A-Za-z\u{3400}-\u{9fff}]").unwrap());
    if !(4..=10).contains(&row.len())
        || !LABEL.is_match(&row[0].text)
        || row[0].paragraph_terminal
        || row[0].text.chars().count() > 30
        || row
            .windows(2)
            .any(|p| p[0].bbox[2] + 0.3 * em >= p[1].bbox[0])
    {
        return false;
    }
    let mut previous = None;
    for l in &row[1..] {
        let text = l.text.trim_matches(ucd::is_space);
        if !YEAR.is_match(text) {
            return false;
        }
        let year = text.chars().take(4).fold(0i32, |v, c| {
            10 * v + ucd::decimal_value(c).unwrap_or_default() as i32
        });
        if previous.is_some_and(|p| !(1..=10).contains(&(year - p))) {
            return false;
        }
        previous = Some(year)
    }
    true
}
/// 同栏下一组年份表头是硬边界，逐行以右端对齐和列数验证连续数据。
pub(super) fn years(s: &Source, excluded: &[Box4]) -> Vec<Candidate> {
    static VALUE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[+−-]?\(?\d+(?:[.,]\d+)*\)?\s*[%‰]?$").unwrap());
    let lines = s
        .lines
        .iter()
        .filter(|l| {
            l.angle == 0
                && matches!(l.semantic_type.as_deref(), None | Some("header" | "footer"))
                && l.effective_height > 0.
                && !l.formula_candidate_only
        })
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return vec![];
    }
    let em = line_em(&lines);
    let rules = s
        .drawings
        .iter()
        .filter(|r| r.orientation == Orientation::Horizontal && width(r.bbox) >= 12. * em)
        .map(|r| r.bbox)
        .collect::<Vec<_>>();
    let groups = docvortex_core::rule_graphics::year_header_groups(
        &lines.iter().map(|l| l.bbox).collect::<Vec<_>>(),
        &rules,
        em,
    );
    let mut seeds = vec![];
    for (rule, indices) in rules.into_iter().zip(groups) {
        let mut row = indices.into_iter().map(|i| lines[i]).collect::<Vec<_>>();
        row.sort_by(|l, r| l.bbox[0].total_cmp(&r.bbox[0]));
        if header(&row, em) {
            seeds.push((rule, row))
        }
    }
    let mut output = vec![];
    for (rule, h) in &seeds {
        let ceiling = seeds
            .iter()
            .filter(|(b, _)| b[1] > rule[3] && geo::axis_overlap(*rule, *b, 0, true) >= 0.9)
            .flat_map(|(_, labels)| labels.iter().map(|l| l.bbox[1]))
            .min_by(f64::total_cmp)
            .unwrap_or(s.size[1]);
        let inside = lines
            .iter()
            .copied()
            .filter(|l| {
                (rule[3]..ceiling).contains(&l.bbox[1])
                    && l.bbox[0] >= rule[0] - 0.3 * em
                    && l.bbox[2] <= rule[2] + 0.3 * em
            })
            .collect::<Vec<_>>();
        let numeric = inside.iter().copied().filter(|l| {
            l.bbox[0] >= h[0].bbox[2] + 0.3 * em
                && VALUE.is_match(l.text.trim_matches(ucd::is_space))
        });
        let rows = horizontal_rows(numeric, s.size, em);
        let n = h.len() - 1;
        let mut group = Vec::<&Row>::new();
        for r in &rows {
            if r.fragments.len() != n
                || group
                    .last()
                    .is_some_and(|v| r.bbox[1] - v.bbox[3] > 2. * em)
                || r.fragments
                    .iter()
                    .zip(&h[1..])
                    .any(|(f, l)| (f.b[2] - l.bbox[2]).abs() > 0.4 * em)
            {
                break;
            }
            group.push(r)
        }
        if group.len() < 3 || group[0].bbox[1] - rule[3] > 1.5 * em {
            continue;
        }
        let mut xs = vec![rule[0]];
        for j in 0..n {
            let left = if j == 0 {
                h[0].bbox[2]
            } else {
                group
                    .iter()
                    .map(|r| r.fragments[j - 1].b[2])
                    .fold(f64::NEG_INFINITY, f64::max)
            };
            let right = group
                .iter()
                .map(|r| r.fragments[j].b[0])
                .fold(f64::INFINITY, f64::min);
            xs.push((left + right) / 2.)
        }
        xs.push(rule[2]);
        let mut ys = vec![
            h.iter().map(|l| l.bbox[1]).fold(f64::INFINITY, f64::min),
            cy(*rule),
        ];
        ys.extend(group.windows(2).map(|p| (p[0].center + p[1].center) / 2.));
        ys.push(group.last().unwrap().bbox[3] + 0.3 * em);
        let b = [xs[0], ys[0], rule[2], *ys.last().unwrap()];
        if blocked(b, excluded, 0.5) {
            continue;
        }
        let members = inside
            .into_iter()
            .filter(|l| {
                l.bbox[1] < b[3]
                    && l.bbox[2] <= xs[1]
                    && (l.bbox[0] - h[0].bbox[0]).abs() <= 0.4 * em
            })
            .collect::<Vec<_>>();
        if members.len() < group.len()
            || members
                .iter()
                .any(|l| !(0.7 * em..=1.35 * em).contains(&l.effective_height))
        {
            continue;
        }
        let ids = h
            .iter()
            .chain(&members)
            .map(|l| l.source_index)
            .chain(group.iter().flat_map(|r| r.indices()))
            .collect();
        output.push(Candidate {
            line_indices: ids,
            inferred_grid: grid(b, &xs, &ys),
            inferred_grid_authoritative: true,
            preserve_inline_font_styles: true,
            ..Candidate::horizontal(b, 14.)
        });
    }
    output
}
/// 匹配与汉字标题右侧横线相连的双列指标表，以紧凑行距、文字长度、单位和列端排除正文。
pub(super) fn metrics(s: &Source, excluded: &[Box4]) -> Vec<Candidate> {
    static HEADING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\u{3400}-\u{9fff}]{4,12}$").unwrap());
    static VALUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[+−-]?\d+(?:[.,]\d+)*(?:\s*[-/]\s*\d+(?:[.,]\d+)*)?(?:\s*[%‰A-Za-z\u{3400}-\u{9fff}]{0,6})?$").unwrap()
    });
    let lines = plain(s);
    let mut out = vec![];
    for &heading in &lines {
        if !HEADING.is_match(heading.text.trim_matches(ucd::is_space)) {
            continue;
        }
        let h = heading.bbox;
        let em = heading.effective_height / 1.5;
        let rules = s
            .drawings
            .iter()
            .filter(|r| {
                r.orientation == Orientation::Horizontal
                    && (r.bbox[0] - h[2]).abs() <= em
                    && (h[1]..=h[3] + 0.5 * em).contains(&r.bbox[1])
                    && width(r.bbox) >= 12. * em
            })
            .collect::<Vec<_>>();
        let [rule] = rules.as_slice() else { continue };
        let peers = lines.iter().copied().filter(|&l| {
            !std::ptr::eq(l, heading)
                && (h[3]..h[3] + 15. * em).contains(&l.bbox[1])
                && l.bbox[0] >= h[0] - 0.4 * em
                && l.bbox[2] <= rule.bbox[2] + 0.3 * em
                && (0.85 * em..=1.15 * em).contains(&l.effective_height)
        });
        let rows = horizontal_rows(peers, s.size, em);
        let mut group = Vec::<&Row>::new();
        for row in &rows {
            let [left, right] = row.fragments.as_slice() else {
                break;
            };
            let t = &left.line.text;
            if group.last().is_some_and(|r| row.bbox[1] - r.bbox[3] > em)
                || !t.chars().any(|c| matches!(c, '\u{3400}'..='\u{9fff}'))
                || t.chars().filter(|&c| !ucd::is_space(c)).count() > 16
                || right.b[0] - left.b[2] < 2. * em
            {
                break;
            }
            group.push(row)
        }
        if group.len() < 5 || !(0.0..=1.5 * em).contains(&(group[0].bbox[1] - h[3])) {
            continue;
        }
        let values = group
            .iter()
            .filter(|r| VALUE.is_match(r.fragments[1].line.text.trim_matches(ucd::is_space)))
            .count();
        if (values as f64) < 0.8 * group.len() as f64
            || spread(group.iter().map(|r| r.fragments[1].b[2])) > 0.4 * em
            || spread(group.iter().map(|r| r.fragments[0].b[0])) > 0.4 * em
        {
            continue;
        }
        let left = group
            .iter()
            .map(|r| r.bbox[0])
            .fold(f64::INFINITY, f64::min)
            - 0.2 * em;
        let right = group
            .iter()
            .map(|r| r.bbox[2])
            .fold(f64::NEG_INFINITY, f64::max)
            + 0.2 * em;
        let split = (group
            .iter()
            .map(|r| r.fragments[0].b[2])
            .fold(f64::NEG_INFINITY, f64::max)
            + group
                .iter()
                .map(|r| r.fragments[1].b[0])
                .fold(f64::INFINITY, f64::min))
            / 2.;
        let b = [
            left,
            group[0].bbox[1] - 0.2 * em,
            right,
            group.last().unwrap().bbox[3] + 0.2 * em,
        ];
        if blocked(b, excluded, 0.5) {
            continue;
        }
        let mut ys = vec![b[1]];
        ys.extend(group.windows(2).map(|p| (p[0].center + p[1].center) / 2.));
        ys.push(b[3]);
        let ann = Annotation::from_lines("caption", [heading])
            .into_iter()
            .collect();
        let members = group
            .iter()
            .flat_map(|r| r.fragments.iter().map(|f| f.line));
        out.push(Candidate {
            inferred_grid_authoritative: true,
            preserve_inline_font_styles: true,
            ..Candidate::with_annotations(b, 14., members, ann, grid(b, &[left, split, right], &ys))
        })
    }
    out
}
/// 独立的无框数字表要求每列在粗体表头中均有字形锚点，至少三行相同列数、列左缘一致。
pub(super) fn unruled(s: &Source, excluded: &[Box4]) -> Vec<Candidate> {
    static NUM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[+−-]?\d+(?:[.,]\d+)*(?:\s*(?:[%‰]|[A-Za-z]{1,8}))?$").unwrap()
    });
    let lines = plain(s)
        .into_iter()
        .filter(|l| !l.compact_formula_cluster)
        .collect::<Vec<_>>();
    let numeric = |l: &Item| NUM.is_match(l.text.trim_matches(ucd::is_space));
    if lines.iter().filter(|l| numeric(l)).take(9).count() < 9 {
        return vec![];
    }
    let em = line_em(&lines);
    let rows = horizontal_rows(lines.iter().copied(), s.size, em)
        .into_iter()
        .filter(|r| {
            (3..=8).contains(&r.fragments.len()) && r.fragments.iter().all(|f| numeric(f.line))
        })
        .collect::<Vec<_>>();
    let mut out = Vec::<Candidate>::new();
    let mut used = BTreeSet::<i64>::new();
    for first in &rows {
        if first.indices().any(|id| used.contains(&id)) {
            continue;
        }
        let columns = first.fragments.iter().map(|f| f.b[0]).collect::<Vec<_>>();
        if columns.windows(2).any(|p| p[1] - p[0] < 1.5 * em) {
            continue;
        }
        let mut group = vec![first];
        for r in &rows {
            if r.center <= first.center {
                continue;
            }
            if r.bbox[1] - group.last().unwrap().bbox[3] > 1.5 * em
                || r.fragments.len() != columns.len()
                || r.fragments
                    .iter()
                    .zip(&columns)
                    .any(|(f, x)| (f.b[0] - x).abs() > 0.3 * em)
            {
                break;
            }
            group.push(r)
        }
        if group.len() < 3 {
            continue;
        }
        let headers = lines
            .iter()
            .copied()
            .filter(|l| {
                bold(l)
                    && (-0.15 * em..=em).contains(&(first.bbox[1] - l.bbox[3]))
                    && (l.bbox[0] - columns[0]).abs() <= 0.3 * em
                    && (0.8 * em..=1.25 * em).contains(&l.effective_height)
                    && l.bbox[2] >= first.bbox[2]
                    && !l.paragraph_terminal
            })
            .collect::<Vec<_>>();
        let &[header] = headers.as_slice() else {
            continue;
        };
        if !columns.iter().all(|x| {
            header.chars.iter().any(|c| {
                !c.text.is_empty()
                    && c.text.chars().all(ucd::is_alpha)
                    && (c.bbox.0[0] - x).abs() <= 0.25 * em
            })
        }) {
            continue;
        }
        let members = std::iter::once(header)
            .chain(
                group
                    .iter()
                    .flat_map(|r| r.fragments.iter().map(|f| f.line)),
            )
            .collect::<Vec<_>>();
        let b = [
            columns[0] - 0.25 * em,
            header.bbox[1] - 0.25 * em,
            members
                .iter()
                .map(|l| l.bbox[2])
                .fold(f64::NEG_INFINITY, f64::max)
                + 0.25 * em,
            group.last().unwrap().bbox[3] + 0.25 * em,
        ];
        if blocked(b, excluded, 0.5) || out.iter().any(|c| geo::overlap(b, c.core(), true) >= 0.5) {
            continue;
        }
        let mut xs = vec![b[0]];
        xs.extend(columns[1..].iter().map(|x| x - 0.1 * em));
        xs.push(b[2]);
        let mut ys = vec![b[1], (header.bbox[3] + first.bbox[1]) / 2.];
        ys.extend(group.windows(2).map(|p| (p[0].bbox[3] + p[1].bbox[1]) / 2.));
        ys.push(b[3]);
        used.extend(members.iter().map(|l| l.source_index));
        out.push(Candidate {
            preserve_inline_font_styles: true,
            ..Candidate::with_annotations(b, 12., members, vec![], grid(b, &xs, &ys))
        })
    }
    out
}
/// 替换旧表按各提名与原表交集的并面积判断，同一片重叠区域只计算一次。
fn coverage(parts: &[Box4]) -> f64 {
    let mut edges = parts.iter().flat_map(|p| [p[0], p[2]]).collect::<Vec<_>>();
    edges.sort_by(f64::total_cmp);
    edges.dedup();
    let mut area = 0.;
    for &[l, r] in edges.array_windows::<2>() {
        let mut spans = parts
            .iter()
            .filter(|p| p[0] <= l && r <= p[2])
            .map(|p| [p[1], p[3]])
            .collect::<Vec<_>>();
        spans.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut end = f64::NEG_INFINITY;
        let mut h = 0.;
        for [t, b] in spans {
            h += (b - t.max(end)).max(0.);
            end = end.max(b)
        }
        area += (r - l) * h;
    }
    area
}
/// 同一组新提名要完整覆盖被其挤掉的旧区域，避免仅有金额的半表抢占混合表格。
pub(super) fn replace(
    base: &mut Vec<Candidate>,
    recovered: &mut Vec<Candidate>,
    mut newer: Vec<Candidate>,
) {
    let mut reject = vec![false; newer.len()];
    for old in base.iter().chain(recovered.iter()) {
        let b = old.core();
        let ids = newer
            .iter()
            .enumerate()
            .filter(|(_, c)| geo::overlap(b, c.core(), true) >= 0.9)
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if ids.is_empty() {
            continue;
        }
        let parts = ids
            .iter()
            .map(|&i| geo::intersection(b, newer[i].core()))
            .collect::<Vec<_>>();
        if coverage(&parts) < 0.9 * width(b) * height(b) {
            for i in ids {
                reject[i] = true
            }
        }
    }
    let mut flags = reject.into_iter();
    newer.retain(|_| !flags.next().unwrap());
    let keep = |old: &Candidate| {
        !newer
            .iter()
            .any(|c| geo::overlap(old.core(), c.core(), true) >= 0.9)
    };
    base.retain(keep);
    recovered.retain(keep);
    base.extend(newer);
}
