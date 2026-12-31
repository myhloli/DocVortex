//! 依据刻度与图形的相对位置判断图表，不将相邻的独立说明文字并入位图。
use super::*;
pub(super) static FIGURE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^\s*fig(?:ure)?\.?[ \t]*\d+[A-Za-z]?(?:\s*[.:])?").unwrap());
/// Unicode 十进制刻度转为原生数值。符号与小数格式已由分类内核验证。
fn value(text: &str) -> f64 {
    text.trim_matches(ucd::is_space)
        .chars()
        .map(|c| {
            if c == '−' {
                '-'
            } else {
                ucd::decimal_value(c)
                    .and_then(|d| char::from_digit(d, 10))
                    .unwrap_or(c)
            }
        })
        .collect::<String>()
        .parse()
        .expect("numeric tick")
}
/// 将成组刻度与唯一的最大邻图配对，纳入短标签和右侧图例。
pub(super) fn axes(s: &Source) -> Vec<Box4> {
    if s.images.is_empty() {
        return vec![];
    }
    let records = s
        .lines
        .iter()
        .filter(|l| {
            l.angle == 0
                && l.semantic_type.is_none()
                && l.effective_height > 0.
                && width(l.bbox) <= 4. * l.effective_height
                && numeric(l, 0)
        })
        .map(|l| (l.bbox, l.effective_height, value(&l.text)))
        .collect::<Vec<_>>();
    let mut out = vec![];
    for (vertical, ids, em) in kernel::raster_axis_groups(&records) {
        let a = union(ids.iter().map(|&i| records[i].0)).unwrap();
        let Some(img) = s
            .images
            .iter()
            .copied()
            .rev()
            .filter(|&b| {
                let (w, h) = (width(b), height(b));
                w >= 8. * em
                    && h >= 8. * em
                    && if vertical {
                        (0.0..=4. * em).contains(&(b[0] - a[2]))
                            && (0.7 * h..=1.25 * h).contains(&height(a))
                            && (cy(a) - cy(b)).abs() <= em
                    } else {
                        (0.0..=2. * em).contains(&(a[1] - b[3]))
                            && (0.7 * w..=1.25 * w).contains(&width(a))
                            && (cx(a) - cx(b)).abs() <= em
                    }
            })
            .max_by(|l, r| geo::area(*l).total_cmp(&geo::area(*r)))
        else {
            continue;
        };
        let window = [
            if vertical {
                a[0] - 0.4 * em
            } else {
                img[0] - 10. * em
            },
            img[1] - 1.5 * em,
            img[2] + if vertical { 2. * em } else { 11. * em },
            img[3] + if vertical { 6.5 * em } else { 2.3 * em },
        ];
        let members = s
            .lines
            .iter()
            .filter(|l| {
                l.angle == 0
                    && !l.caption_start
                    && l.semantic_type.is_none()
                    && (0.6 * em..=1.8 * em).contains(&l.effective_height)
                    && geo::overlap(l.bbox, window, false) >= 0.95
            })
            .map(|l| l.bbox);
        let legends = s.images.iter().copied().filter(|&b| {
            !vertical
                && (0.0..=4. * em).contains(&(b[0] - img[2]))
                && width(b) <= 10. * em
                && height(b) <= 6. * em
                && geo::axis_overlap(b, img, 1, true) >= 0.8
        });
        let b = members
            .chain(legends)
            .fold(geo::union_pair(img, a), geo::union_pair);
        out.push(expand(b, 0.2 * em))
    }
    out
}
/// 图表上方同字形、同缩进且有明显短尾的两行说明单独组成段落。
pub(crate) fn descriptions(s: &mut Source) {
    static PREFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(?:\d+[.)、]|[•▪])").unwrap());
    let mut next = s
        .lines
        .iter()
        .filter_map(|l| l.paragraph_group)
        .max()
        .unwrap_or(0)
        + 1;
    for b in axes(s) {
        let mut above = (0..s.lines.len())
            .filter(|&i| {
                let l = &s.lines[i];
                l.angle == 0
                    && l.semantic_type.is_none()
                    && l.paragraph_group.is_none()
                    && !l.caption_start
                    && l.font_signature.is_some()
                    && (0.0..=5. * l.effective_height).contains(&(b[1] - l.bbox[3]))
                    && geo::axis_overlap(l.bbox, b, 0, true) >= 0.3
            })
            .collect::<Vec<_>>();
        above.sort_by(|&i, &j| s.lines[i].bbox[1].total_cmp(&s.lines[j].bbox[1]));
        for pair in above.windows(2) {
            let (i, j) = (pair[0], pair[1]);
            let (l, r) = (&s.lines[i], &s.lines[j]);
            let em = l.effective_height;
            if em > 0.
                && l.font_signature == r.font_signature
                && (0.9 * em..=1.1 * em).contains(&r.effective_height)
                && (l.bbox[0] - r.bbox[0]).abs() <= 0.2 * em
                && width(l.bbox) >= 10. * em
                && width(r.bbox) <= 0.6 * width(l.bbox)
                && (0.0..=0.75 * em).contains(&(r.bbox[1] - l.bbox[3]))
                && !l.paragraph_terminal
                && !PREFIX.is_match(&r.text)
                && (0.0..=3. * em).contains(&(b[1] - r.bbox[3]))
            {
                s.lines[i].paragraph_group = Some(next);
                s.lines[j].paragraph_group = Some(next);
                next += 1;
            }
        }
    }
}
/// 结合宽松 CJK 字框、成组填充矩形和刻度文字定位堆叠柱形。
pub(super) fn stacked(s: &Source, em: f64) -> Vec<Box4> {
    static TICK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d+(?:[.,]\d+)?$").unwrap());
    let mut out = vec![];
    if !s.inflated() {
        return out;
    }
    for path in &s.snap.paths {
        let bars = &path.rectangle_bboxes;
        if !path.fill_visible
            || bars.len() < 4
            || !bars
                .iter()
                .all(|&v| (0.25 * em..=2. * em).contains(&width(v)))
        {
            continue;
        }
        let baseline = median(bars.iter().map(|b| b[3]).collect());
        let mut ordered = bars.clone();
        ordered.sort_by(|a, b| a[0].total_cmp(&b[0]));
        if bars
            .iter()
            .filter(|a| (a[3] - baseline).abs() <= 0.2 * em)
            .count()
            * 4
            < bars.len() * 3
            || ordered.windows(2).any(|p| p[1][0] - p[0][2] < 0.2 * em)
            || !bars.iter().any(|&v| height(v) >= 3. * em)
        {
            continue;
        }
        let b = s
            .snap
            .paths
            .iter()
            .filter(|p| p.fill_visible)
            .flat_map(|p| p.rectangle_bboxes.iter().copied())
            .filter(|v| {
                v[3] <= baseline + 0.2 * em
                    && bars
                        .iter()
                        .any(|a| (a[0] - v[0]).abs() <= 0.1 * em && (a[2] - v[2]).abs() <= 0.1 * em)
            })
            .fold(geo::union(bars).unwrap(), geo::union_pair);
        let ticks = s
            .lines
            .iter()
            .filter(|l| {
                (0.0..=4. * em).contains(&(b[0] - l.bbox[2]))
                    && (b[1] - 2. * em..=b[3] + em).contains(&cy(l.bbox))
                    && TICK.is_match(l.text.trim_matches(ucd::is_space))
            })
            .map(|l| l.bbox)
            .collect::<Vec<_>>();
        if ticks.len() < 3 {
            continue;
        }
        let axes = s
            .drawings
            .iter()
            .filter(|r| {
                r.orientation == Orientation::Horizontal
                    && geo::axis_overlap(r.bbox, b, 0, true) >= 0.9
                    && (b[1] - 2. * em..=b[3] + 0.2 * em).contains(&r.bbox[1])
            })
            .map(|r| r.bbox);
        let labels = s
            .snap
            .paths
            .iter()
            .filter(|p| {
                p.fill_visible
                    && p.segment_count >= 8
                    && (b[0] - 2. * em..=b[2] + em).contains(&p.bbox[0])
                    && (baseline..=baseline + 4. * em).contains(&p.bbox[1])
                    && width(p.bbox) <= 3. * em
                    && height(p.bbox) <= 4. * em
            })
            .map(|p| p.bbox);
        out.push(
            ticks
                .into_iter()
                .chain(axes)
                .chain(labels)
                .fold(b, geo::union_pair),
        )
    }
    out
}
/// 同心路径需要上方图注与至少两处百分比文字共同佐证，允许短折线引出标注。
pub(super) fn rings(s: &Source, em: f64) -> Vec<Box4> {
    static PERCENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*\d+(?:[.,]\d+)?\s*%\s*$").unwrap());
    let titles = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && FIGURE.is_match(&l.text))
        .collect::<Vec<_>>();
    if titles.is_empty() {
        return vec![];
    }
    let paths = s
        .snap
        .paths
        .iter()
        .filter(|p| {
            p.form_depth == 0
                && p.stroke_visible
                && p.segment_count >= 7
                && side(p.bbox) >= 4. * em
                && (0.7..=1.3).contains(&(width(p.bbox) / height(p.bbox).max(0.1)))
        })
        .collect::<Vec<_>>();
    let mut out = vec![];
    for &p in &paths {
        let b = p.bbox;
        let d = width(b).max(height(b));
        if d > 0.4 * s.size[0] || d > 0.4 * s.size[1] {
            continue;
        }
        let peers = paths
            .iter()
            .copied()
            .filter(|q| {
                !std::ptr::eq(*q, p)
                    && geo::overlap(q.bbox, b, true) >= 0.9
                    && (cx(q.bbox) - cx(b)).abs() <= 0.08 * d
                    && (cy(q.bbox) - cy(b)).abs() <= 0.08 * d
            })
            .map(|p| p.bbox);
        let Some(inner) = union(peers) else { continue };
        if !titles.iter().any(|l| {
            (0.0..=10. * em).contains(&(b[1] - l.bbox[3]))
                && geo::axis_overlap(l.bbox, b, 0, true) >= 0.5
        }) || s
            .lines
            .iter()
            .filter(|l| PERCENT.is_match(&l.text) && distance(l.bbox, b) <= 0.5 * d)
            .take(2)
            .count()
            < 2
        {
            continue;
        }
        let full = s
            .snap
            .paths
            .iter()
            .filter(|p| {
                p.form_depth == 0
                    && p.stroke_visible
                    && (2..=5).contains(&p.segment_count)
                    && geo::overlap(p.bbox, b, true) >= 0.1
                    && width(p.bbox) <= 0.7 * d
                    && height(p.bbox) <= 0.8 * d
            })
            .map(|p| p.bbox)
            .fold(geo::union_pair(b, inner), geo::union_pair);
        if !out.iter().any(|&a| geo::overlap(full, a, false) >= 0.9) {
            out.push(full)
        }
    }
    out
}
