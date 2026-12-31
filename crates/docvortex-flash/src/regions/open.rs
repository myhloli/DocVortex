//! 缺少左右外轨的原生表格。行跨越内部轨道时必须得到表题、字形和二次恢复三者验证。
use super::*;
use table::text::{Glyph, Row as TextRow};
/// 求每行空白的公共区间，窄于字形尺度的槽不能分列。
fn gutters<'a>(rows: impl Iterator<Item = &'a Vec<&'a Glyph>>, w: f64, min: f64) -> Vec<Size> {
    let mut current = vec![[0., w]];
    for row in rows {
        let mut end = row[0].bbox[2];
        let mut gaps = vec![];
        for g in &row[1..] {
            if g.bbox[0] - end >= min {
                gaps.push([end, g.bbox[0]])
            }
            end = end.max(g.bbox[2])
        }
        let mut common = vec![];
        for [l, r] in current {
            for &[a, b] in &gaps {
                let span = [l.max(a), r.min(b)];
                if span[1] - span[0] >= min {
                    common.push(span)
                }
            }
        }
        current = common;
        if current.is_empty() {
            break;
        }
    }
    current
}
/// 每个字形须完整放入单元并且不能缺列。
fn cells(glyphs: &[&Glyph], tracks: &[f64]) -> Option<Vec<String>> {
    let mut values = vec![String::new(); tracks.len() - 1];
    for g in glyphs {
        let j = tracks
            .partition_point(|&x| x <= cx(g.bbox))
            .checked_sub(1)?;
        if j >= values.len() || g.bbox[0] < tracks[j] - 0.25 || g.bbox[2] > tracks[j + 1] + 0.25 {
            return None;
        }
        values[j].push_str(&g.text)
    }
    values.iter().all(|s| !s.is_empty()).then_some(values)
}
/// 跨列表头必须完整位于同一对印刷边界之内，在次级列名上方留下切分空白。
fn header(
    upper: &TextRow,
    lower: &[&Glyph],
    tracks: &[f64],
    printed: &[f64],
    em: f64,
) -> Option<(Vec<Size>, f64)> {
    let mut groups = vec![];
    let mut top = f64::NEG_INFINITY;
    let mut bottom = f64::INFINITY;
    let mut bounds = vec![0.];
    bounds.extend_from_slice(printed);
    bounds.push(*tracks.last()?);
    for t in &upper.tokens {
        let [l, _, r, b] = t.bbox;
        if tracks.partition_point(|&x| x <= l) == tracks.partition_point(|&x| x <= r) {
            continue;
        }
        let &[a, z] = bounds
            .array_windows::<2>()
            .find(|p| p[0] <= l && r <= p[1])?;
        if groups.contains(&[a, z]) || ((l + r - a - z) / 2.).abs() > em {
            return None;
        }
        let leaf = lower
            .iter()
            .filter(|g| a <= g.bbox[0] && g.bbox[2] <= z)
            .map(|g| g.bbox[1])
            .min_by(f64::total_cmp)?;
        if leaf <= b {
            return None;
        }
        groups.push([a, z]);
        top = top.max(b);
        bottom = bottom.min(leaf)
    }
    (!groups.is_empty() && top < bottom).then_some((groups, (top + bottom) / 2.))
}
/// 对穿过文字行的真实竖线，按字形间共同列沟推断完整表格，并用区域恢复结果逐字核验。
fn infer(s: &Source, b: Box4, divider: f64, rails: &[Box4]) -> Option<Vec<Axis>> {
    static VALUE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:[+−-]?\d+(?:[.,]\d+)*(?:[%‰a-zA-Z]{1,3})?[∗*†‡]?|[-–—])$").unwrap()
    });
    let [x, y, right, bottom] = b;
    let divider = divider - y;
    let mut page = PdfTablePage {
        page_size: s.size,
        geometry: PdfPageTextGeometry::from_chars(s.chars.clone()),
        ..Default::default()
    };
    let text = table::region_text(table::Region::new(&page, b, 0))?;
    let em = text.median_glyph_height;
    let by_id = text
        .glyphs
        .iter()
        .map(|g| (g.glyph_id, g))
        .collect::<HashMap<_, _>>();
    let rows = text
        .rows
        .iter()
        .map(|r| r.glyph_ids.iter().map(|id| by_id[id]).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    if rows.iter().any(Vec::is_empty) {
        return None;
    }
    let centers = rows
        .iter()
        .map(|v| median(v.iter().map(|g| cy(g.bbox)).collect()))
        .collect::<Vec<_>>();
    let levels = centers.partition_point(|&v| v <= divider);
    let data = &rows[levels..];
    if !(1..=2).contains(&levels) || data.len() < 4 {
        return None;
    }
    let distances = centers[levels..]
        .windows(2)
        .map(|p| p[1] - p[0])
        .collect::<Vec<_>>();
    let pitch = median(distances.clone());
    if !(0.9 * em..=2. * em).contains(&pitch)
        || distances.iter().any(|v| (v - pitch).abs() > 0.35 * em)
    {
        return None;
    }
    let gaps = gutters(data.iter().chain([&rows[levels - 1]]), width(b), 0.55 * em);
    if !(3..=24).contains(&gaps.len()) {
        return None;
    }
    let mut printed = rails.iter().map(|&p| cx(p) - x).collect::<Vec<_>>();
    printed.sort_by(f64::total_cmp);
    if printed
        .iter()
        .any(|v| !gaps.iter().any(|p| (p[0]..=p[1]).contains(v)))
    {
        return None;
    }
    let mut tracks = vec![0.];
    for [l, r] in gaps {
        tracks.push(
            printed
                .iter()
                .copied()
                .find(|p| (l..=r).contains(p))
                .unwrap_or((l + r) / 2.),
        )
    }
    tracks.push(width(b));
    cells(&rows[levels - 1], &tracks)?;
    for row in data {
        let cols = cells(row, &tracks)?;
        if VALUE.is_match(&cols[0]) || cols[1..].iter().filter(|v| VALUE.is_match(v)).count() < 2 {
            return None;
        }
    }
    let (groups, split) = if levels == 2 {
        header(&text.rows[0], &rows[1], &tracks, &printed, em)?
    } else {
        (vec![], 0.)
    };
    let mut ys = vec![0., divider];
    ys.extend(centers[levels..].windows(2).map(|p| (p[0] + p[1]) / 2.));
    ys.push(bottom - y);
    let mut grid = tracks
        .iter()
        .map(|&v| {
            Axis::vertical(
                x + v,
                y + if groups.iter().any(|p| p[0] < v && v < p[1]) {
                    split
                } else {
                    0.
                },
                bottom,
            )
        })
        .collect::<Vec<_>>();
    grid.extend(ys.iter().map(|v| Axis::horizontal(y + v, x, right)));
    grid.extend(
        groups
            .iter()
            .map(|[a, z]| Axis::horizontal(y + split, x + a, x + z)),
    );
    page.drawing_lines = grid;
    let result = table::native(table::Region::new(&page, b, 0))?;
    if result.rows != rows.len() || result.cols + 1 != tracks.len() {
        return None;
    }
    let assigned = result
        .cells
        .iter()
        .flat_map(|c| c.source_char_indices.iter().copied())
        .collect::<Vec<_>>();
    (assigned.len() == text.glyphs.len()
        && assigned.into_iter().collect::<HashSet<_>>()
            == text
                .glyphs
                .iter()
                .map(|g| g.source_index)
                .collect::<HashSet<_>>())
    .then_some(page.drawing_lines)
}
/// 缺顶线的表头只允许每列一个独立、对齐、非正文的短标签。
fn extra<'a>(lines: &[&'a Item], b: Box4, tracks: &[Box4], em: f64) -> Vec<&'a Item> {
    static LABEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\s*(?:table|figure|表|图)\s*[\dIVX]").unwrap());
    let mut xs = tracks.iter().copied().map(cx).collect::<Vec<_>>();
    xs.sort_by(f64::total_cmp);
    xs.insert(0, b[0]);
    xs.push(b[2]);
    let mut output = vec![];
    let mut used = HashSet::new();
    for &l in lines {
        let p = l.bbox;
        if l.caption_start
            || !(0.0..=1.5 * em).contains(&(b[1] - p[3]))
            || !(0.7 * em..=1.35 * em).contains(&l.effective_height)
            || p[0] < b[0]
            || p[2] > b[2]
            || !(1..=5).contains(&l.text.split_whitespace().count())
            || l.paragraph_terminal
            || LABEL.is_match(&l.text)
        {
            continue;
        }
        if let Some(i) = xs.windows(2).position(|v| v[0] <= p[0] && p[2] <= v[1]) {
            if !used.insert(i) {
                return vec![];
            }
            output.push(l)
        }
    }
    if output.len() < 2 || spread(output.iter().map(|l| cy(l.bbox))) > 0.3 * em {
        return vec![];
    }
    output
}
/// 从浅色行带和左侧连续序号恢复缺失的横边，保留原来印刷的真实内轨。
fn missing(
    s: &Source,
    b: Box4,
    rule: Box4,
    members: &[&Item],
    tracks: &[Box4],
    horizontal: &[Box4],
    em: f64,
) -> Vec<Axis> {
    static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,3}$").unwrap());
    let mut edges = vec![b[1], b[3]];
    for p in &s.snap.paths {
        let v = p.bbox;
        if p.fill_visible
            && p.segment_count == 5
            && p.fill_rgba
                .is_some_and(|c| c[..3].iter().all(|&n| n >= 180))
            && (v[0] - b[0]).abs() <= em
            && (v[2] - b[2]).abs() <= em
            && v[1] >= b[1]
            && v[3] > v[1]
            && v[3] <= b[3] + 0.2 * em
        {
            edges.extend([v[1], v[3].min(b[3])])
        }
    }
    let left = tracks.iter().copied().map(cx).fold(f64::INFINITY, f64::min);
    let mut keys = members
        .iter()
        .filter(|l| {
            cx(l.bbox) < left
                && l.bbox[1] >= rule[3] - 0.25 * em
                && KEY.is_match(l.text.trim_matches(ucd::is_space))
        })
        .collect::<Vec<_>>();
    keys.sort_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]));
    if keys.len() >= 4
        && keys.windows(2).all(|p| {
            decimal(p[0].text.trim_matches(ucd::is_space)).map(|x| x + 1)
                == decimal(p[1].text.trim_matches(ucd::is_space))
        })
    {
        edges.extend(
            keys.windows(2)
                .map(|p| (cy(p[0].bbox) + cy(p[1].bbox)) / 2.),
        )
    }
    edges.sort_by(f64::total_cmp);
    edges.dedup();
    edges
        .into_iter()
        .filter(|y| {
            !horizontal.iter().any(|&p| {
                (cy(p) - y).abs() <= 0.25 * em
                    && (p[0] - b[0]).abs() <= em
                    && (p[2] - b[2]).abs() <= em
            })
        })
        .map(|y| Axis::horizontal(y, b[0], b[2]))
        .collect()
}
/// 横线由长到短处理，竖轨必须形成稳定的上下界。已有完整外框的区域由封闭网格流程处理。
pub(super) fn detect(s: &Source, excluded: &[Box4]) -> Vec<Candidate> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\s*(?:table|tab\.?|表格?)\s*(?:\d+(?:\.\d+)*|[IVX]+)[.:：\s]").unwrap()
    });
    let lines = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && l.effective_height > 0.)
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return vec![];
    }
    let em = line_em(&lines);
    let vertical = s
        .drawings
        .iter()
        .filter(|r| r.orientation == Orientation::Vertical && height(r.bbox) >= 5. * em)
        .map(|r| r.bbox)
        .collect::<Vec<_>>();
    if vertical.len() < 2 {
        return vec![];
    }
    let mut horizontal = s
        .drawings
        .iter()
        .filter(|r| r.orientation == Orientation::Horizontal && width(r.bbox) >= 6. * em)
        .map(|r| r.bbox)
        .collect::<Vec<_>>();
    horizontal.sort_by(|&l, &r| width(r).total_cmp(&width(l)));
    let mut output = Vec::<Candidate>::new();
    for &rule in &horizontal {
        let tracks = vertical
            .iter()
            .copied()
            .filter(|&p| {
                rule[0] + em < cx(p)
                    && cx(p) < rule[2] - em
                    && (p[1] - 0.3 * em..=p[3] + 0.3 * em).contains(&cy(rule))
            })
            .collect::<Vec<_>>();
        if tracks.len() < 2 {
            continue;
        }
        let [_, top, _, bottom] = union(tracks.iter().copied()).unwrap();
        let drift = spread(tracks.iter().map(|p| p[3]));
        let count = horizontal
            .iter()
            .filter(|&&p| {
                (top..=bottom).contains(&cy(p))
                    && (p[0] - rule[0]).abs() <= 0.3 * em
                    && (p[2] - rule[2]).abs() <= 0.3 * em
            })
            .count();
        if spread(tracks.iter().map(|p| p[1])) > 3. * em
            || drift > 1.5 * em
            || drift > em && count < 3
        {
            continue;
        }
        let mut b = [rule[0], top, rule[2], bottom];
        if [b[0], b[2]].into_iter().all(|x| {
            vertical.iter().any(|&p| {
                (cx(p) - x).abs() <= 0.3 * em && p[1] <= top + 0.3 * em && p[3] >= bottom - 0.3 * em
            })
        }) || blocked(b, excluded, 0.5)
            || output
                .iter()
                .any(|c| geo::overlap(b, c.core(), false) >= 0.9)
        {
            continue;
        }
        let mut members = lines
            .iter()
            .copied()
            .filter(|l| {
                (top - 0.25 * em..=bottom + 0.25 * em).contains(&cy(l.bbox))
                    && l.bbox[0] >= b[0] - 0.25 * em
                    && l.bbox[2] <= b[2] + 0.25 * em
            })
            .collect::<Vec<_>>();
        let headers = extra(&lines, b, &tracks, em);
        members.extend(&headers);
        let rows = center_rows(members.clone(), 0.5 * em);
        let data = rows
            .iter()
            .filter(|row| row.iter().all(|l| l.bbox[1] >= rule[3] - 0.25 * em))
            .collect::<Vec<_>>();
        let short = tracks.len() >= 3
            && count >= 2
            && rows
                .iter()
                .any(|row| row.len() >= 3 && row.iter().all(|l| l.bbox[3] < rule[1]));
        if data.iter().filter(|row| row.len() >= 2).count() < (if short { 2 } else { 4 })
            || data.iter().any(|row| {
                row.iter().any(|l| {
                    width(l.bbox) > 0.75 * width(rule) && l.text.split_whitespace().count() > 6
                })
            })
        {
            continue;
        }
        let long = tracks
            .iter()
            .copied()
            .filter(|p| p[1] <= top + 0.5 * em)
            .collect::<Vec<_>>();
        if data.iter().any(|row| {
            row.iter().any(|l| {
                long.iter()
                    .any(|&p| l.bbox[0] + 0.3 * em < cx(p) && cx(p) < l.bbox[2] - 0.3 * em)
            })
        }) {
            let local = || {
                s.lines
                    .iter()
                    .filter(|l| geo::axis_overlap(l.bbox, b, 0, true) >= 0.5)
            };
            let annotations = captioned::bounded_lines(local(), b, em, 2.);
            if annotations.first().is_some_and(|a| {
                local().any(|l| a.line_indices.contains(&l.source_index) && LABEL.is_match(&l.text))
            }) && let Some(grid) = infer(s, b, cy(rule), &long)
            {
                output.push(Candidate {
                    inferred_grid_authoritative: true,
                    preserve_inline_font_styles: true,
                    ..Candidate::with_annotations(b, 12., members, annotations, grid)
                })
            }
            continue;
        }
        for l in &members {
            b[1] = b[1].min(l.bbox[1]);
            b[3] = b[3].max(l.bbox[3])
        }
        let annotations = captioned::bounded(s, b, em, 2.);
        let mut axes = grid(b, &[b[0], b[2]], &[]);
        if !headers.is_empty() {
            axes.extend(
                tracks
                    .iter()
                    .map(|&p| Axis::vertical(cx(p), b[1], top.max(p[1]))),
            )
        }
        axes.extend(missing(s, b, rule, &members, &tracks, &horizontal, em));
        output.push(Candidate::with_annotations(
            b,
            12.,
            members,
            annotations,
            axes,
        ))
    }
    output
}
/// 若已确认网格完整包含该开放候选或其独立题名，不移除已有主体。
pub(super) fn reconcile(base: &mut Vec<Candidate>, recovered: &mut Vec<Candidate>) {
    recovered.retain(|c| {
        !base.iter().any(|old| {
            let bounds = old.core();
            geo::overlap(c.core(), bounds, false) >= 0.98
                || c.inferred_grid_authoritative
                    && geo::overlap(c.core(), bounds, true) >= 0.5
                    && c.annotations.iter().any(|a| {
                        bounds[1] < a.bbox[1] && a.bbox[1] < a.bbox[3] && a.bbox[3] < bounds[3]
                    })
        })
    });
    base.retain(|old| {
        !recovered
            .iter()
            .any(|c| geo::overlap(old.core(), c.core(), false) >= 0.9)
    })
}
