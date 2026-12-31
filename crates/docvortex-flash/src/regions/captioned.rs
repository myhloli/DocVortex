//! 编号表题把稀疏短表与临近正文分隔开。题名行框和表体核心框始终分开保存。
use super::*;
/// 当没有显式编号时，短粗体且水平居中的独立题名也可以作为锚点。
pub(crate) fn bounded(s: &Source, b: Box4, em: f64, below_gap: f64) -> Vec<Annotation> {
    bounded_lines(s.lines.iter(), b, em, below_gap)
}
/// 文字跨越竖轨时只在表格自身的水平带中寻找题名和续行。
pub(super) fn bounded_lines<'a>(
    items: impl Iterator<Item = &'a Item>,
    b: Box4,
    em: f64,
    below_gap: f64,
) -> Vec<Annotation> {
    static SEED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\s*(?:table|tab\.?|表格?)\s*(?:[:：]|(?:\d+(?:\.\d+)*|[IVX]+)[.:：\s])")
            .unwrap()
    });
    static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*[\d.,:() -]+\s*$").unwrap());
    let mut lines = items.filter(|l| l.angle == 0).collect::<Vec<_>>();
    let mut seeds = lines
        .iter()
        .copied()
        .filter(|l| {
            let p = l.bbox;
            SEED.is_match(&l.text)
                && geo::axis_overlap(p, b, 0, true) >= 0.5
                && ((0.0..=4. * em).contains(&(b[1] - p[3]))
                    || (0.0..=below_gap * em).contains(&(p[1] - b[3])))
        })
        .collect::<Vec<_>>();
    if seeds.is_empty() {
        seeds.extend(lines.iter().copied().filter(|l| {
            let p = l.bbox;
            let w = width(b);
            (l.dominant_font_weight.is_some_and(|x| x >= 600.)
                || l.font_signature.as_ref().is_some_and(|(name, flags)| {
                    inline::detection::bold_metadata(name, *flags, l.dominant_font_weight)
                }))
                && (0.0..=0.75 * em).contains(&(b[1] - p[3]))
                && (0.1 * w..=0.7 * w).contains(&width(p))
                && (cx(p) - cx(b)).abs() <= 0.03 * w
                && !NUM.is_match(&l.text)
        }))
    }
    let gap = |l: &Item| (l.bbox[3] - b[1]).abs().min((l.bbox[1] - b[3]).abs());
    let Some(seed) = seeds.into_iter().min_by(|l, r| gap(l).total_cmp(&gap(r))) else {
        return vec![];
    };
    let a = seed.bbox;
    let below = a[1] >= b[3];
    let mut members = vec![seed];
    let mut bounds = a;
    lines.sort_by(|l, r| position(l.bbox, r.bbox));
    for l in lines {
        if std::ptr::eq(seed, l) {
            continue;
        }
        let p = l.bbox;
        let size = (l.effective_height - seed.effective_height).abs();
        if !((cy(p) - cy(a)).abs() <= 0.3 * em
            && (0.0..=4. * em).contains(&(p[0] - bounds[2]))
            && size <= 0.2 * em
            && p[2] <= b[2] + em)
        {
            if p[1] < a[1] + 0.5 * em || if below { p[1] < b[3] } else { p[3] > b[1] } {
                continue;
            }
            if p[1] - bounds[3] > 0.8 * em
                || size > 0.2 * em
                || geo::axis_overlap(p, a, 0, true) < 0.5
            {
                break;
            }
        }
        members.push(l);
        bounds = geo::union_pair(bounds, p)
    }
    Annotation::from_lines("caption", members)
        .into_iter()
        .collect()
}
/// 单列短表由相邻文字行中线生成行轨；已有邻近描边时吸附到其中心。
fn single_grid(b: Box4, rows: &[Vec<&Item>], aligned: &[Box4], em: f64) -> Vec<Axis> {
    let mut grid = vec![
        Axis::vertical(b[0], b[1], b[3]),
        Axis::vertical(b[2], b[1], b[3]),
    ];
    let edges = std::iter::once((b[1], b[1]))
        .chain(rows.windows(2).map(|pair| {
            let a = pair[0][0].bbox;
            let next = pair[1][0].bbox[1];
            ((a[3].max(a[1]) + next) / 2., (a[3] + next) / 2.)
        }))
        .chain([(b[3], b[3])]);
    for (pos, y) in edges {
        let nearest = aligned
            .iter()
            .copied()
            .map(cy)
            .min_by(|a, c| (a - pos).abs().total_cmp(&(c - pos).abs()))
            .unwrap();
        grid.push(Axis::horizontal(
            if (nearest - y).abs() <= 0.5 * em {
                nearest
            } else {
                y
            },
            b[0],
            b[2],
        ))
    }
    grid
}
/// 使用下方题名与三条物理横线恢复单列项目表和单行数值表。
pub(super) fn short(s: &Source, excluded: &[Box4], _audit: &mut merge::Audit) -> Vec<Candidate> {
    let lines = rules::fragments(
        s.lines
            .iter()
            .filter(|l| l.angle == 0 && l.effective_height > 0.),
        s.size,
    );
    if lines.is_empty() {
        return vec![];
    }
    let em = median(lines.iter().map(|l| l.line.effective_height).collect());
    let captions = notes::captions(&lines, em);
    #[cfg(feature = "validation")]
    if _audit.log.is_some() {
        _audit.push(
            "captions",
            std::iter::once(serde_json::json!([
                0,
                captions
                    .iter()
                    .map(|f| f.line.source_index)
                    .collect::<Vec<_>>()
            ])),
        )
    }
    let rules = s
        .drawings
        .iter()
        .filter(|r| r.orientation == Orientation::Horizontal && width(r.bbox) >= 6. * em)
        .map(|r| r.bbox)
        .collect::<Vec<_>>();
    let mut output = vec![];
    for c in &captions {
        let Some(end) = rules
            .iter()
            .copied()
            .rev()
            .filter(|&b| {
                (0.0..=2. * em).contains(&(c.b[1] - b[3]))
                    && geo::axis_overlap(b, c.b, 0, true) >= 0.8
            })
            .max_by(|a, b| a[3].total_cmp(&b[3]))
        else {
            continue;
        };
        let floor = captions
            .iter()
            .filter(|l| l.b[3] < end[1] && geo::axis_overlap(l.b, end, 0, true) >= 0.8)
            .map(|l| l.b[3])
            .max_by(f64::total_cmp)
            .unwrap_or(0.);
        let mut aligned = rules
            .iter()
            .copied()
            .filter(|b| {
                floor < b[1]
                    && b[1] <= end[1]
                    && (b[0] - end[0]).abs() <= 0.3 * em
                    && (b[2] - end[2]).abs() <= 0.3 * em
            })
            .collect::<Vec<_>>();
        if aligned.len() != 3 {
            continue;
        }
        aligned.sort_by(|a, b| a[1].total_cmp(&b[1]));
        let b = [end[0], aligned[0][1], end[2], end[3]];
        if blocked(b, excluded, 0.5) {
            continue;
        }
        let members = lines
            .iter()
            .filter(|f| geo::overlap(f.b, b, false) >= 0.9)
            .map(|f| f.line)
            .collect::<Vec<_>>();
        let rows = center_rows(members.clone(), 0.5 * em);
        let single = rows.len() >= 5
            && rows
                .iter()
                .all(|row| row.len() == 1 && row[0].text.split_whitespace().count() <= 5);
        let paired = rows.len() == 2
            && rows[1].len() >= 3
            && (rows[0].len() == rows[1].len()
                || rows[0].len() == 1
                    && rows[0][0].text.split_whitespace().count() == rows[1].len());
        if !single && !paired
            || paired
                && rows[1]
                    .iter()
                    .filter(|l| l.text.chars().any(ucd::is_decimal))
                    .count()
                    < 2
        {
            continue;
        }
        let grid = if single {
            single_grid(b, &rows, &aligned, em)
        } else {
            vec![]
        };
        let annotations = bounded(s, b, em, 2.);
        output.push(Candidate::with_annotations(
            b,
            9.,
            members,
            annotations,
            grid,
        ))
    }
    output
}

/// 用经上下两条横线共同限定的区间识别配对文本和留白答题表格。
pub(super) fn bounded_pairs(s: &Source, excluded: &[Box4], blank: bool) -> Vec<Candidate> {
    let lines = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && l.effective_height > 0.)
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return vec![];
    }
    let em = line_em(&lines);
    let (w, lo, hi) = if blank { (6., 5., 20.) } else { (8., 4., 15.) };
    let mut rules = s
        .drawings
        .iter()
        .filter(|d| d.orientation == Orientation::Horizontal && width(d.bbox) >= w * em)
        .map(|d| d.bbox)
        .collect::<Vec<_>>();
    rules.sort_by(|a, b| a[1].total_cmp(&b[1]));
    rules
        .windows(2)
        .filter_map(|pair| {
            let (top, bottom) = (pair[0], pair[1]);
            let b = [top[0], top[1], top[2], bottom[3]];
            if (top[0] - bottom[0]).abs() > 0.25 * em
                || (top[2] - bottom[2]).abs() > 0.25 * em
                || !(lo * em..=hi * em).contains(&(bottom[1] - top[3]))
                || blocked(b, excluded, 0.5)
            {
                return None;
            }
            let ann = bounded(s, b, em, 2.);
            if ann.len() != 1 {
                return None;
            }
            let mut members = lines
                .iter()
                .copied()
                .filter(|l| geo::overlap(l.bbox, b, false) >= 0.9)
                .collect::<Vec<_>>();
            let axes = if blank {
                if ann[0].bbox[3] > b[1]
                    || s.drawings.iter().any(|r| {
                        r.orientation == Orientation::Vertical
                            && geo::axis_overlap(b, r.bbox, 1, true) >= 0.5
                            && (b[0]..=b[2]).contains(&cx(r.bbox))
                    })
                {
                    return None;
                }
                answer_columns(&mut members, b, top[3], bottom[1], em)?
            } else {
                if ann[0].bbox[1] < b[3] {
                    return None;
                }
                paired_columns(s, &members, b, em)?
            };
            let mut c = Candidate::with_annotations(b, 12., members, ann, axes);
            c.preserve_inline_font_styles = !blank;
            Some(c)
        })
        .collect()
}
/// 表头仅有一个显著大于排字间距的空档时，按该空档划分作答区。
fn split_header(l: &Item) -> Option<f64> {
    let em = l.effective_height;
    let mut chars = l
        .chars
        .iter()
        .filter(|c| !c.text.trim().is_empty())
        .map(|c| c.bbox.0)
        .collect::<Vec<_>>();
    chars.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let gaps = chars
        .windows(2)
        .map(|p| (p[1][0] - p[0][2], (p[1][0] + p[0][2]) / 2.))
        .filter(|(d, _)| *d > 0.1 * em)
        .collect::<Vec<_>>();
    if gaps.len() < 2 {
        return None;
    }
    let cutoff = (0.6 * em).max(2.5 * median(gaps.iter().map(|g| g.0).collect()));
    let mut xs = gaps.into_iter().filter(|g| g.0 >= cutoff);
    let x = xs.next()?.1;
    xs.next().is_none().then_some(x)
}
/// 题干的左缘、行距和字号均须稳定，避免给正文旁的空白补列。
fn answer_columns(
    lines: &mut [&Item],
    b: Box4,
    top: f64,
    bottom: f64,
    em: f64,
) -> Option<Vec<Axis>> {
    if !(6..=13).contains(&lines.len()) {
        return None;
    }
    lines.sort_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]));
    let h = lines[0];
    let (name, flags) = h.font_signature.as_ref()?;
    if !inline::detection::bold_metadata(name, *flags, h.dominant_font_weight)
        || h.bbox[1] - top > em
        || bottom - lines.last()?.bbox[3] > em
    {
        return None;
    }
    let x = split_header(h)?;
    if x - b[0] < 3. * em
        || b[2] - x < 4. * em
        || lines[1..].iter().any(|l| {
            l.text.split_whitespace().count() > 3
                || l.paragraph_terminal
                || (l.bbox[0] - h.bbox[0]).abs() > 0.35 * em
                || l.bbox[2] > x - 0.35 * em
                || !(0.8 * h.effective_height..=1.2 * h.effective_height)
                    .contains(&l.effective_height)
        })
        || lines
            .windows(2)
            .any(|p| !(0.2 * em..=1.5 * em).contains(&(p[1].bbox[1] - p[0].bbox[3])))
    {
        return None;
    }
    Some(grid(
        b,
        &[b[0], x, b[2]],
        &row_edges(b, &lines.iter().map(|l| l.bbox).collect::<Vec<_>>()),
    ))
}
/// 深色通栏表头以下至少两行给出双列证据，右侧的起始字形必须逐行存在。
fn paired_columns(s: &Source, lines: &[&Item], b: Box4, em: f64) -> Option<Vec<Axis>> {
    let mut fills = s.snap.paths.iter().filter(|p| {
        p.fill_visible
            && p.segment_count == 5
            && p.fill_rgba
                .is_some_and(|[r, g, b, _]| r.max(g).max(b) <= 120)
            && (0..3).all(|i| (p.bbox[i] - b[i]).abs() <= 0.25 * em)
            && (0.75 * em..=2. * em).contains(&height(p.bbox))
    });
    let fill = fills.next()?.bbox;
    if fills.next().is_some() {
        return None;
    }
    let data = lines
        .iter()
        .copied()
        .filter(|l| geo::overlap(l.bbox, fill, false) < 0.9)
        .collect::<Vec<_>>();
    if data.len() + 1 != lines.len() {
        return None;
    }
    let rows = horizontal_rows(data.iter().copied(), s.size, em);
    let paired = rows
        .iter()
        .filter(|r| r.fragments.len() == 2)
        .collect::<Vec<_>>();
    if !(4..=10).contains(&rows.len()) || paired.len() < 2 {
        return None;
    }
    let starts = [0, 1].map(|i| median(paired.iter().map(|r| r.fragments[i].b[0]).collect()));
    let right = starts[1];
    if right - starts[0] < 3. * em
        || paired
            .iter()
            .any(|r| (0..2).any(|i| (r.fragments[i].b[0] - starts[i]).abs() > 0.25 * em))
    {
        return None;
    }
    let glyphs = data
        .iter()
        .flat_map(|l| &l.chars)
        .filter(|c| !c.text.trim().is_empty())
        .map(|c| c.bbox.0)
        .collect::<Vec<_>>();
    if !rows.iter().all(|r| {
        glyphs.iter().any(|&g| {
            (g[0] - right).abs() <= 0.1 * em
                && (r.bbox[1] - 0.3 * em..=r.bbox[3] + 0.3 * em).contains(&cy(g))
        })
    }) {
        return None;
    }
    let end = glyphs
        .iter()
        .filter(|g| g[0] < right - 0.2 * em)
        .map(|g| g[2])
        .max_by(f64::total_cmp)?;
    if !(0.0..=3. * em).contains(&(right - end)) {
        return None;
    }
    let mut edges = row_edges(b, &rows.iter().map(|r| r.bbox).collect::<Vec<_>>());
    edges.insert(1, fill[3]);
    let mut axes = grid(b, &[b[0], b[2]], &edges);
    axes.insert(2, Axis::vertical((right + end) / 2., fill[3], b[3]));
    Some(axes)
}
/// 右侧沿页边被裁切的三列表单，需由双行表头、逐行左栏和三条竖线共同确认。
pub(super) fn clipped(s: &Source, excluded: &[Box4]) -> Option<Candidate> {
    let lines = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && l.effective_height > 0.)
        .collect::<Vec<_>>();
    if lines.is_empty() {
        return None;
    }
    let em = line_em(&lines);
    let w = s.size[0];
    let horizontal = || {
        s.drawings
            .iter()
            .filter(|d| d.orientation == Orientation::Horizontal)
            .map(|d| d.bbox)
    };
    let mut ends = horizontal()
        .filter(|&p| (p[2] - w).abs() <= 0.1 * em && width(p) >= 8. * em)
        .collect::<Vec<_>>();
    ends.sort_by(|a, b| a[1].total_cmp(&b[1]));
    if ends.len() < 4 {
        return None;
    }
    let first = ends[0];
    let left = ends.iter().map(|p| p[0]).min_by(f64::total_cmp)?;
    let b = [left, first[1], w, ends.last()?[3]];
    if !(6. * em..=20. * em).contains(&height(b))
        || ends.iter().any(|p| (p[0] - first[0]).abs() > 0.25 * em)
        || blocked(b, excluded, 0.5)
    {
        return None;
    }
    let mut vertical = s
        .drawings
        .iter()
        .filter(|d| d.orientation == Orientation::Vertical)
        .map(|d| d.bbox)
        .filter(|&p| {
            (left - 0.25 * em..w - em).contains(&cx(p))
                && p[3].min(b[3]) - p[1].max(b[1]) >= 0.65 * height(b)
        })
        .collect::<Vec<_>>();
    vertical.sort_by(|a, b| a[0].total_cmp(&b[0]));
    if vertical.len() != 3 || (cx(vertical[0]) - left).abs() > 0.25 * em {
        return None;
    }
    let mut xs = vertical.into_iter().map(cx).chain([w]).collect::<Vec<_>>();
    if xs.windows(2).any(|p| p[1] - p[0] < 3. * em) {
        return None;
    }
    let mut rows = horizontal()
        .filter(|&p| {
            (b[1]..=b[3]).contains(&cy(p))
                && (p[0] - left).abs() <= 0.25 * em
                && p[2] >= xs[2] - 0.25 * em
        })
        .collect::<Vec<_>>();
    rows.sort_by(|a, b| a[1].total_cmp(&b[1]));
    let ys = rows.into_iter().map(cy).collect::<Vec<_>>();
    if !(6..=12).contains(&ys.len())
        || ys
            .windows(2)
            .any(|p| !(0.75 * em..=4. * em).contains(&(p[1] - p[0])))
    {
        return None;
    }
    let members = lines
        .into_iter()
        .filter(|l| geo::overlap(l.bbox, b, false) >= 0.9)
        .collect::<Vec<_>>();
    let mut header = members
        .iter()
        .copied()
        .filter(|l| l.bbox[3] <= ys[1])
        .collect::<Vec<_>>();
    let data = members
        .iter()
        .copied()
        .filter(|l| l.bbox[1] >= ys[1])
        .collect::<Vec<_>>();
    if header.len() != 4
        || header.iter().any(|l| l.paragraph_terminal)
        || data.is_empty()
        || data.iter().any(|l| l.bbox[2] > xs[1] - 0.5 * em)
        || !ys[1..]
            .windows(2)
            .all(|p| data.iter().any(|l| (p[0]..=p[1]).contains(&cy(l.bbox))))
    {
        return None;
    }
    header.sort_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]));
    let (lhs, rhs): (Vec<_>, Vec<_>) = header.into_iter().partition(|l| cx(l.bbox) < xs[2]);
    if lhs.len() != 2
        || lhs
            .iter()
            .zip(&rhs)
            .any(|(l, r)| (l.bbox[1] - r.bbox[1]).abs() > 0.2 * em)
    {
        return None;
    }
    let x = rhs[0].bbox[0].min(rhs[1].bbox[0]);
    if lhs[0].bbox[2].max(lhs[1].bbox[2]) + 0.25 * em > x {
        return None;
    }
    xs[2] = xs[2].min(x - 0.1 * em);
    let axes = grid([xs[0], ys[0], w, *ys.last()?], &xs, &ys);
    Some(Candidate {
        preserve_inline_font_styles: true,
        inferred_grid_authoritative: true,
        ..Candidate::with_annotations(b, 120., members, vec![], axes)
    })
}
