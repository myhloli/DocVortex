//! 有编号表题的数值表。识别跨列标题、单位和脚注，再复用已验证的列名恢复单行续表。
use super::*;
static TITLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*(?:table|tab\.?|表)\s*\d").unwrap());
static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\*?[+−-]?\d+(?:[.,]\d+)*(?:\s*(?:[%‰]|[A-Za-z]{1,8}))?$").unwrap()
});

/// 仅在整行都是年份且可定位到原始字符时拆出各年的表头范围。
pub(crate) fn year_parts(l: &Item) -> Option<Vec<Box4>> {
    static YEAR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\d{4}(?:[-–]\d{4}|[A-Za-z]\d?)?$").unwrap());
    let words = l.text.split_whitespace().collect::<Vec<_>>();
    if words.len() < 3 || l.chars.is_empty() || words.iter().any(|w| !YEAR.is_match(w)) {
        return None;
    }
    let raw = l.chars.iter().map(|c| c.text.as_str()).collect::<String>();
    let mut start = 0;
    let mut parts = vec![];
    for w in words {
        let at = start + raw[start..].find(w)?;
        let i = raw[..at].chars().count();
        let n = w.chars().count();
        parts.push(union(
            l.chars
                .get(i..i + n)?
                .iter()
                .filter(|c| !c.text.trim().is_empty())
                .map(|c| c.bbox.0),
        )?);
        start = at + w.len();
    }
    Some(parts)
}
/// 表尾只接受一个紧邻表体的注释起点，续行需同字体且左对齐。
pub(crate) fn nearby(lines: &[&Item], b: Box4, em: f64) -> Option<Annotation> {
    static NOTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:\*[A-Za-z]|(?:Source|Notes?|来源|注)\s*[:：])").unwrap()
    });
    let mut seeds = lines.iter().copied().filter(|l| {
        (0.0..=2. * em).contains(&(l.bbox[1] - b[3]))
            && geo::axis_overlap(l.bbox, b, 0, true) >= 0.5
            && NOTE.is_match(l.text.trim())
            && (l.text.split_whitespace().count() >= 4
                || l.text
                    .chars()
                    .filter(|ch| ('\u{3400}'..='\u{9fff}').contains(ch))
                    .count()
                    >= 4)
    });
    let seed = seeds.next()?;
    if seeds.next().is_some() {
        return None;
    }
    let mut members = vec![seed];
    let mut rest = lines
        .iter()
        .copied()
        .filter(|l| l.bbox[1] > seed.bbox[1])
        .collect::<Vec<_>>();
    rest.sort_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]));
    for l in rest {
        if l.font_signature != seed.font_signature
            || !(-0.25 * em..=0.75 * em).contains(&(l.bbox[1] - members.last()?.bbox[3]))
            || (l.bbox[0] - seed.bbox[0]).abs() > 0.5 * em
        {
            break;
        }
        members.push(l)
    }
    Annotation::from_lines("footnote", members)
}
/// 从每个上层标题下的末级列名中寻找连续的最宽跨度，再取多层中最靠上的一层。
fn span(
    parts: &[Box4],
    leaves: &[(usize, usize)],
    n: usize,
    em: f64,
) -> Option<(usize, usize, f64)> {
    parts
        .iter()
        .enumerate()
        .filter_map(|(i, &up)| {
            let below = leaves
                .iter()
                .copied()
                .filter(|&(j, _)| j != i && parts[j][1] >= up[3] - 0.1 * em)
                .collect::<Vec<_>>();
            if below.len() < 2 {
                return None;
            }
            let mut best = None;
            for lo in 0..n - 1 {
                for hi in lo + 1..n {
                    if best.is_some_and(|(a, b, _)| hi - lo <= b - a) {
                        continue;
                    }
                    let mut seen = 0u32;
                    let b = union(below.iter().filter(|(_, c)| (lo..=hi).contains(c)).map(
                        |&(j, c)| {
                            seen |= 1 << c;
                            parts[j]
                        },
                    ));
                    if let Some(b) = b
                        && seen.count_ones() as usize == hi - lo + 1
                        && (cx(up) - cx(b)).abs() <= 1.1 * em
                        && width(up) >= 0.2 * width(b)
                    {
                        best = Some((lo, hi, (up[3] + b[1]) / 2.))
                    }
                }
            }
            best
        })
        .min_by(|a, b| a.2.total_cmp(&b.2))
}
/// 两个非重叠列之间以间隙中心作为推断分界点，外缘用字号留边。
fn edges(cols: &[Box4], pad: f64) -> Option<Vec<f64>> {
    if cols.windows(2).any(|p| p[0][2] >= p[1][0]) {
        return None;
    }
    Some(
        std::iter::once(cols.first()?[0] - pad)
            .chain(cols.windows(2).map(|p| (p[0][2] + p[1][0]) / 2.))
            .chain([cols.last()?[2] + pad])
            .collect(),
    )
}
/// 用同页已经确认的完整表头切分连续字形，拒绝多义和跨列重叠。
fn repeated(
    lines: &[&Item],
    rows: &[Row],
    known: &[Vec<String>],
    used: &BTreeSet<i64>,
    em: f64,
    excluded: &[Box4],
) -> Vec<Candidate> {
    static VAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\d+(?:[.,]\d+)*(?:\s*[A-Za-z]{1,8})?$").unwrap());
    if known.is_empty() {
        return vec![];
    }
    lines
        .iter()
        .copied()
        .filter_map(|l| {
            if l.chars.is_empty() || used.contains(&l.source_index) {
                return None;
            }
            let chars = l
                .chars
                .iter()
                .filter(|c| !c.text.trim().is_empty())
                .collect::<Vec<_>>();
            let raw = chars.iter().map(|c| c.text.as_str()).collect::<String>();
            let mut matching = known
                .iter()
                .filter(|labels| labels.concat().split_whitespace().collect::<String>() == raw);
            let labels = matching.next()?;
            if matching.next().is_some() {
                return None;
            }
            let mut following = rows.iter().filter(|row| {
                row.fragments.len() == labels.len()
                    && (0.0..=0.75 * em).contains(&(row.bbox[1] - l.bbox[3]))
                    && row
                        .fragments
                        .iter()
                        .all(|f| VAL.is_match(f.line.text.trim()))
            });
            let row = following.next()?;
            if following.next().is_some() {
                return None;
            }
            let mut cols = vec![];
            let mut i = 0;
            for (label, f) in labels.iter().zip(&row.fragments) {
                let n = label.chars().filter(|c| !c.is_whitespace()).count();
                let part = union(chars.get(i..i + n)?.iter().map(|c| c.bbox.0))?;
                cols.push(geo::union_pair(part, f.b));
                i += n;
            }
            let xs = edges(&cols, 0.2 * em)?;
            let b = [
                xs[0],
                l.bbox[1] - 0.2 * em,
                *xs.last()?,
                row.bbox[3] + 0.2 * em,
            ];
            if blocked(b, excluded, 0.5) {
                return None;
            }
            let ys = [b[1], (l.bbox[3] + row.bbox[1]) / 2., b[3]];
            Some(Candidate {
                line_indices: std::iter::once(l.source_index)
                    .chain(row.indices())
                    .collect(),
                inferred_grid: grid(b, &xs, &ys),
                inferred_grid_authoritative: true,
                preserve_inline_font_styles: true,
                ..Candidate::horizontal(b, 12.)
            })
        })
        .collect()
}
/// 在等列、等距且重复对齐的数值行上方验证表头。只有表题也成立时才认领表身。
pub(super) fn detect(s: &Source, excluded: &[Box4]) -> Vec<Candidate> {
    static LETTER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[A-Za-z\u3400-\u9fff]").unwrap());
    let lines = plain(s);
    let mut result: Vec<Candidate> = vec![];
    if lines
        .iter()
        .filter(|l| NUMBER.is_match(l.text.trim()))
        .take(6)
        .count()
        < 6
    {
        return result;
    }
    let by_id = lines
        .iter()
        .map(|&l| (l.source_index, l))
        .collect::<BTreeMap<_, _>>();
    if !lines.iter().any(|l| TITLE.is_match(&l.text))
        && s.lines
            .iter()
            .all(|l| l.angle != 0 || by_id.contains_key(&l.source_index))
    {
        return result;
    }
    let em = line_em(&lines);
    let rows = horizontal_rows(lines.iter().copied(), s.size, em);
    let data = rows
        .iter()
        .filter(|r| {
            (3..=10).contains(&r.fragments.len())
                && r.fragments[0].line.text.split_whitespace().count() <= 5
                && r.fragments[1..]
                    .iter()
                    .all(|f| NUMBER.is_match(f.line.text.trim()))
        })
        .collect::<Vec<_>>();
    let mut known = vec![];
    let mut used = BTreeSet::new();
    for &first in &data {
        if first.indices().any(|i| used.contains(&i)) {
            continue;
        }
        let mut group = vec![first];
        let n = first.fragments.len();
        for &r in data.iter().filter(|r| r.center > first.center) {
            if r.fragments.len() != n
                || !(-0.15 * em..=1.5 * em).contains(&(r.bbox[1] - group.last().unwrap().bbox[3]))
                || r.fragments.iter().zip(&first.fragments).any(|(f, g)| {
                    [0, 2].iter().all(|&i| (f.b[i] - g.b[i]).abs() > 0.5 * em)
                        && (cx(f.b) - cx(g.b)).abs() > 0.5 * em
                })
            {
                break;
            }
            group.push(r)
        }
        if group.len() < 3 {
            continue;
        }
        let mut cols = (0..n)
            .map(|j| union(group.iter().map(|r| r.fragments[j].b)).unwrap())
            .collect::<Vec<_>>();
        if cols.windows(2).any(|p| p[1][0] - p[0][2] < 0.4 * em) {
            continue;
        }
        let anchors = (0..n)
            .map(|j| median(group.iter().map(|r| r.fragments[j].b[0]).collect()))
            .collect::<Vec<_>>();
        let mut headers = lines
            .iter()
            .copied()
            .filter(|l| {
                (0.0..=4. * em).contains(&(first.bbox[1] - l.bbox[3]))
                    && (0.8..=1.25).contains(&(l.effective_height / em))
                    && !l.paragraph_terminal
                    && (1..=8).contains(&l.text.split_whitespace().count())
                    && !TITLE.is_match(&l.text)
                    && l.bbox[0] >= first.bbox[0] - em
                    && l.bbox[2] <= first.bbox[2] + 8. * em
            })
            .collect::<Vec<_>>();
        if headers
            .iter()
            .filter(|l| LETTER.is_match(&l.text) && !NUMBER.is_match(l.text.trim()))
            .count()
            < 2
        {
            continue;
        }
        let header = union(headers.iter().map(|l| l.bbox)).unwrap();
        let parts = headers
            .iter()
            .flat_map(|l| year_parts(l).unwrap_or_else(|| vec![l.bbox]))
            .collect::<Vec<_>>();
        let mut occupied = BTreeSet::new();
        let mut leaves = vec![];
        for (i, &p) in parts.iter().enumerate() {
            if header[3] - p[3] > 0.8 * em {
                continue;
            }
            let j = (0..n)
                .min_by(|&a, &b| {
                    (cx(p) - anchors[a])
                        .abs()
                        .total_cmp(&(cx(p) - anchors[b]).abs())
                })
                .unwrap();
            let d = anchors
                .iter()
                .copied()
                .filter(|&v| v != anchors[j])
                .map(|v| (v - anchors[j]).abs())
                .min_by(f64::total_cmp)
                .unwrap_or(em);
            if width(p) <= 1.8 * d {
                leaves.push((i, j));
                occupied.insert(j);
                cols[j] = geo::union_pair(cols[j], p)
            }
        }
        if occupied.len() < n - 1 {
            continue;
        }
        let Some(mut xs) = edges(&cols, 0.25 * em) else {
            continue;
        };
        let b = [
            xs[0],
            header[1],
            xs[n],
            group.last().unwrap().bbox[3] + 0.2 * em,
        ];
        if blocked(b, excluded, 0.5)
            || result
                .iter()
                .any(|c| geo::overlap(b, c.core(), true) >= 0.5)
        {
            continue;
        }
        let mut ann = captioned::bounded(s, b, em, 2.5);
        if !ann
            .first()
            .and_then(|a| a.line_indices.first())
            .and_then(|i| by_id.get(i))
            .is_some_and(|l| TITLE.is_match(&l.text))
        {
            continue;
        }
        for i in 1..n {
            let mut native = s
                .drawings
                .iter()
                .filter(|d| {
                    d.orientation == Orientation::Vertical
                        && height(d.bbox) >= 0.7 * (b[3] - first.bbox[1])
                })
                .map(|d| cx(d.bbox))
                .filter(|&x| cols[i - 1][2] < x && x < cols[i][0]);
            if let Some(x) = native.next()
                && native.next().is_none()
            {
                xs[i] = x
            }
        }
        let split = (header[3] + first.bbox[1]) / 2.;
        let mut ys = row_edges(b, &group.iter().map(|r| r.bbox).collect::<Vec<_>>());
        ys.insert(1, split);
        let span = span(&parts, &leaves, n, em);
        let mut axes = grid(b, &[b[0], b[2]], &[]);
        for (i, &x) in xs.iter().enumerate().take(n).skip(1) {
            let top = span
                .filter(|&(a, z, _)| a < i && i <= z)
                .map_or(b[1], |v| v.2);
            axes.push(Axis::vertical(x, top, b[3]))
        }
        if let Some((a, z, y)) = span {
            axes.push(Axis::horizontal(y, xs[a], xs[z + 1]));
            axes.extend(
                s.drawings
                    .iter()
                    .filter(|d| {
                        d.orientation == Orientation::Horizontal
                            && b[1] < d.bbox[1]
                            && d.bbox[1] < split
                            && width(d.bbox) >= 0.9 * width(b)
                            && geo::axis_overlap(d.bbox, b, 0, true) >= 0.9
                    })
                    .map(Axis::from),
            )
        }
        axes.extend(ys.into_iter().map(|y| Axis::horizontal(y, b[0], b[2])));
        ann.extend(nearby(&lines, b, em));
        let members = headers
            .iter()
            .copied()
            .chain(group.iter().flat_map(|r| r.indices()).map(|i| by_id[&i]));
        let c = Candidate {
            preserve_inline_font_styles: true,
            inferred_grid_authoritative: true,
            ..Candidate::with_annotations(b, 12., members, ann, axes)
        };
        used.extend(&c.line_indices);
        result.push(c);
        if span.is_none() && headers.len() == n {
            headers.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
            known.push(headers.iter().map(|l| l.text.clone()).collect())
        }
    }
    result.extend(repeated(&lines, &rows, &known, &used, em, excluded));
    result
}
