//! 以重复底纹、文字墨迹带和稳定列间空隙确认没有完整外框的表格。
use super::*;
/// 同一条填充带允许多个相接的矩形，先依垂直范围分层，随后横向拼接。
fn tiers(s: &Source) -> Vec<Box4> {
    let [w, h] = s.size;
    let mut rects = s
        .snap
        .paths
        .iter()
        .filter(|p| {
            p.form_depth == 0
                && p.fill_visible
                && p.fill_rgba
                    .is_some_and(|[r, g, b, a]| a > 0 && r.min(g).min(b) < 250)
        })
        .flat_map(|p| p.rectangle_bboxes.iter().copied())
        .filter(|&b| (0.002 * h..=0.09 * h).contains(&height(b)))
        .collect::<Vec<_>>();
    rects.sort_by(|a, b| position(*a, *b));
    let mut out = vec![];
    let mut i = 0;
    while i < rects.len() {
        let b = rects[i];
        let t = 0.1 * height(b);
        let start = i;
        i += 1;
        while i < rects.len() && (rects[i][1] - b[1]).abs() <= t && (rects[i][3] - b[3]).abs() <= t
        {
            i += 1
        }
        rects[start..i].sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mut p = rects[start];
        for &v in &rects[start + 1..i] {
            if v[0] <= p[2] + 0.12 * height(v) {
                p = geo::union_pair(p, v)
            } else {
                if width(p) >= 0.15 * w {
                    out.push(p)
                }
                p = v
            }
        }
        if width(p) >= 0.15 * w {
            out.push(p)
        }
    }
    out
}
/// 同宽等高色带在每行或隔行出现，至少三条才建立候选。
fn repeated(s: &Source) -> Vec<Vec<Box4>> {
    let mut groups: Vec<Vec<Box4>> = vec![];
    for b in tiers(s) {
        if let Some(g) = groups.iter_mut().rev().find(|g| {
            let a = g[0];
            let h = height(a);
            let d = b[1] - g.last().unwrap()[1];
            (a[0] - b[0]).abs().max((a[2] - b[2]).abs()) <= 0.2 * h
                && (height(b) - h).abs() <= 0.18 * h
                && (0.85 * h..=2.15 * h).contains(&d)
                && (g.len() < 2 || (d - (g[1][1] - a[1])).abs() <= 0.2 * h)
        }) {
            g.push(b)
        } else {
            groups.push(vec![b])
        }
    }
    groups.retain(|g| g.len() >= 3);
    groups
}
struct Band<'a> {
    b: Box4,
    lines: Vec<&'a Item>,
}
impl Band<'_> {
    /// 用文字墨迹联合框中心与色带中心进行匹配。
    fn y(&self) -> f64 {
        cy(self.b)
    }
    /// 至少一个字母或数字的片段才参与空隙计算。
    fn boxes(&self, numeric: bool) -> Vec<Box4> {
        let mut boxes = self
            .lines
            .iter()
            .filter(|l| {
                if numeric {
                    table::numeric_value(&l.text) && l.text.chars().any(ucd::is_decimal)
                } else {
                    l.text
                        .chars()
                        .any(|v| ucd::is_alpha(v) || ucd::is_numeric(v))
                }
            })
            .map(|l| l.ink())
            .collect::<Vec<_>>();
        boxes.sort_by(|a, b| a.partial_cmp(b).unwrap());
        boxes
    }
    /// 排除字间空白，保留列间可形成通道的宽间隙。
    fn gaps(&self, gap: f64) -> Vec<Size> {
        self.boxes(false)
            .windows(2)
            .filter(|p| p[1][0] - p[0][2] >= gap)
            .map(|p| [p[0][2], p[1][0]])
            .collect()
    }
    /// 延伸行要覆盖所有已确认列隙的中心。
    fn follows(&self, gaps: &[Size], gap: f64) -> bool {
        let spans = self.gaps(gap);
        !gaps.is_empty() && gaps.iter().all(|[l, r]| across(&spans, (l + r) / 2.))
    }
    /// 带有字母的独立片段数量用于识别表头。
    fn alpha(&self) -> usize {
        self.lines
            .iter()
            .filter(|l| l.text.chars().any(ucd::is_alpha))
            .count()
    }
}
/// 行带以持续更新的墨迹框聚合，遇到文字行的边缘轻微越界仍保留整行供后续检查。
fn bands(lines: &[Item], b: Box4, t: f64, pad: f64) -> Vec<Band<'_>> {
    let mut visible = lines
        .iter()
        .filter(|l| l.angle == 0 && !l.formula_candidate_only && !l.blank())
        .map(|l| (l.ink(), l))
        .filter(|(p, _)| {
            (b[1] - pad..=b[3] + pad).contains(&cy(*p)) && p[2] >= b[0] && p[0] <= b[2]
        })
        .collect::<Vec<_>>();
    visible.sort_by(|a, b| cy(a.0).total_cmp(&cy(b.0)));
    let mut groups: Vec<Band> = vec![];
    for (p, l) in visible {
        if let Some(g) = groups.last_mut()
            && (cy(p) - g.y()).abs() <= t
        {
            g.b = geo::union_pair(g.b, p);
            g.lines.push(l)
        } else {
            groups.push(Band {
                b: p,
                lines: vec![l],
            })
        }
    }
    groups
}
/// 检查单一横坐标是否落在该行某一空档中。
fn across(gaps: &[Size], x: f64) -> bool {
    gaps.iter().any(|p| p[0] <= x && x <= p[1])
}
/// 所有表体行共同保留的有效列隙。
fn persistent(gaps: &[Vec<Size>], min: f64) -> Vec<Size> {
    let mut common = gaps[0].clone();
    for row in &gaps[1..] {
        common = common
            .iter()
            .flat_map(|a| row.iter().map(move |b| [a[0].max(b[0]), a[1].min(b[1])]))
            .filter(|p| p[1] - p[0] >= min)
            .collect();
        if common.is_empty() {
            break;
        }
    }
    common
}
/// 按数值对的右端点识别跨行重复出现的两列，允许少量空单元格。
fn numeric(rows: &[&Band], pitch: f64) -> Vec<Size> {
    let t = 0.25 * pitch;
    let mut tracks: Vec<Vec<(usize, Box4, Box4)>> = vec![];
    for (i, r) in rows.iter().enumerate() {
        for &[l, h] in r.boxes(true).array_windows::<2>() {
            if h[0] - l[2] < 0.5 * pitch {
                continue;
            }
            if let Some(g) = tracks
                .iter_mut()
                .find(|g| (g[0].1[2] - l[2]).abs() <= t && (g[0].2[2] - h[2]).abs() <= t)
            {
                g.push((i, l, h))
            } else {
                tracks.push(vec![(i, l, h)])
            }
        }
    }
    tracks
        .into_iter()
        .filter_map(|g| {
            let n = g.iter().map(|v| v.0).collect::<BTreeSet<_>>().len();
            if n < 3 || (n as f64) < 0.6 * rows.len() as f64 {
                return None;
            }
            let l = g.iter().map(|p| p.1[2]).max_by(f64::total_cmp)?;
            let r = g.iter().map(|p| p.2[0]).min_by(f64::total_cmp)?;
            (r - l >= 0.5 * pitch).then_some([l, r])
        })
        .collect()
}
/// 原生横边可由多段重叠短线组成，累计覆盖宽度时消除重叠。
fn edges(s: &Source, b: Box4, pitch: f64) -> Vec<f64> {
    let mut rules = s
        .drawings
        .iter()
        .filter(|r| r.orientation == Orientation::Horizontal)
        .map(|r| r.bbox)
        .filter(|&p| p[0] >= b[0] - 0.2 * pitch && p[2] <= b[2] + 0.2 * pitch && p[2] > p[0])
        .collect::<Vec<_>>();
    rules.sort_by(|&a, &b| cy(a).total_cmp(&cy(b)));
    let mut out = vec![];
    let mut i = 0;
    while i < rules.len() {
        let start = i;
        i += 1;
        while i < rules.len() && (cy(rules[i]) - cy(rules[start])).abs() <= 0.09 * pitch {
            i += 1
        }
        let group = &rules[start..i];
        let mut ranges = group.iter().map(|p| [p[0], p[2]]).collect::<Vec<_>>();
        ranges.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let [left, mut end] = ranges[0];
        let mut w = end - left;
        for &[l, r] in &ranges[1..] {
            w += (r - l.max(end)).max(0.);
            end = end.max(r)
        }
        if (left - b[0]).abs() <= 0.2 * pitch
            && (end - b[2]).abs() <= 0.2 * pitch
            && w >= 0.85 * width(b)
        {
            out.push(median(group.iter().copied().map(cy).collect()))
        }
    }
    out
}
/// 逐个检查色带中心与文字行的一一对应，以及首尾非着色的表头、末行。
fn candidate(s: &Source, fills: &[Box4]) -> Option<Candidate> {
    let area = union(fills.iter().copied())?;
    let [l, mut top, r, mut bottom] = area;
    let h = median(fills.iter().copied().map(height).collect());
    let step = if fills[1][1] - fills[0][1] > 1.5 * h {
        2
    } else {
        1
    };
    let pitch = median(fills.windows(2).map(|p| p[1][1] - p[0][1]).collect()) / step as f64;
    let all = bands(&s.lines, area, 0.32 * pitch, 1.5 * pitch);
    let mut rows = all
        .iter()
        .filter(|g| (top..=bottom).contains(&g.y()))
        .collect::<Vec<_>>();
    if rows.len() != (fills.len() - 1) * step + 1
        || rows
            .iter()
            .enumerate()
            .any(|(i, v)| (v.y() - rows[0].y() - i as f64 * pitch).abs() > 0.26 * pitch)
        || fills
            .iter()
            .enumerate()
            .any(|(i, p)| !(p[1]..=p[3]).contains(&rows[i * step].y()))
    {
        return None;
    }
    let gap = (1.4 * h).max(0.05 * (r - l));
    let gaps = rows.iter().map(|v| v.gaps(gap)).collect::<Vec<_>>();
    let common = gaps[1]
        .iter()
        .map(|[a, b]| (a + b) / 2.)
        .find(|&x| gaps[2..].iter().all(|v| across(v, x)))?;
    let mut channels = persistent(&gaps[1..], 0.5 * gap);
    let values = numeric(&rows, pitch);
    let edges = edges(s, area, pitch);
    if let Some(prev) = all.iter().rev().find(|v| v.y() < top)
        && (rows[0].y() - prev.y() - pitch).abs() <= 0.26 * pitch
        && across(&prev.gaps(gap), common)
        && (edges
            .iter()
            .any(|y| (prev.b[1] - 0.6 * pitch..=prev.b[1]).contains(y))
            || prev.alpha() > 0 && rows[0].alpha() == 0
            || edges
                .iter()
                .any(|y| (prev.b[3] - 0.1 * pitch..=top + 0.15 * pitch).contains(y))
                && prev.follows(&channels, gap)
                && prev.alpha() >= 2
                && !prev.lines.iter().any(|l| notes::CAPTION.is_match(&l.text)))
    {
        rows.insert(0, prev);
        top = edges
            .iter()
            .copied()
            .filter(|y| (prev.b[1] - 0.6 * pitch..=prev.b[1]).contains(y))
            .fold(prev.b[1], f64::min)
    } else if gaps[0].is_empty() {
        return None;
    }
    if step == 2
        && let Some(next) = all.iter().find(|v| v.y() > bottom)
        && (next.y() - rows.last()?.y() - pitch).abs() <= 0.26 * pitch
        && next.follows(&channels, gap)
    {
        bottom = edges
            .iter()
            .copied()
            .filter(|y| (next.b[3] - 0.08 * pitch..=next.b[3] + 0.45 * pitch).contains(y))
            .min_by(f64::total_cmp)?;
        rows.push(next)
    }
    let ink = union(rows.iter().map(|v| v.b))?;
    if ink[0] < l - 0.2 * pitch || ink[2] > r + 0.2 * pitch {
        return None;
    }
    bottom = edges
        .iter()
        .copied()
        .filter(|y| (bottom..=bottom + 0.25 * pitch).contains(y))
        .fold(bottom, f64::max);
    let b = [
        (l.min(ink[0]) - 0.2 * pitch).max(0.),
        (top - 0.12 * pitch).max(0.),
        (r.max(ink[2]) + 0.2 * pitch).min(s.size[0]),
        (bottom + 0.12 * pitch).min(s.size[1]),
    ];
    channels.extend(values);
    channels.sort_by(|a, b| a.partial_cmp(b).unwrap());
    channels.dedup();
    Some(Candidate {
        line_indices: rows
            .iter()
            .flat_map(|v| &v.lines)
            .map(|l| l.source_index)
            .collect(),
        verification: Some(Verification {
            verified_region_rows: rows.len(),
            verified_region_gutters: channels,
            verified_region_body_band: Some([area[1], bottom]),
            ..Default::default()
        }),
        ..Candidate::horizontal(b, 80.)
    })
}
/// 不允许只切去一部分矢量图，表体必须完整覆盖相交的图形证据。
pub(super) fn detect(s: &Source, excluded: &[Box4], graphics: &[Box4]) -> Vec<Candidate> {
    repeated(s)
        .iter()
        .filter_map(|fills| {
            if blocked(union(fills.iter().copied())?, excluded, 0.15) {
                return None;
            }
            let c = candidate(s, fills)?;
            (!blocked(c.bbox, excluded, 0.15)
                && !graphics.iter().any(|&g| {
                    geo::overlap(c.bbox, g, true) >= 0.25 && geo::overlap(g, c.bbox, false) < 0.9
                }))
            .then_some(c)
        })
        .collect()
}
/// 宽列隙左侧为说明，右侧至少有两处数串。返回掩去字母和数字的格式以比较行间重复性。
fn label_shape(row: &Band, em: f64) -> Option<String> {
    static NUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d+").unwrap());
    static LETTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{L}\p{Nl}\p{No}]+").unwrap());
    let mut items = row.lines.clone();
    items.sort_by(|a, b| a.ink()[0].total_cmp(&b.ink()[0]));
    let (value, labels) = items.split_last()?;
    let left = union(labels.iter().map(|l| l.ink()))?;
    if value.ink()[0] - left[2] < 3.5 * em
        || width(value.ink()) > 9. * em
        || !labels[0]
            .text
            .trim_start()
            .chars()
            .next()
            .is_some_and(ucd::is_alpha)
        || !labels
            .iter()
            .any(|l| l.text.chars().filter(|&c| ucd::is_alpha(c)).take(3).count() >= 3)
        || NUM.find_iter(&value.text).take(2).count() < 2
    {
        return None;
    }
    let v = value.text.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(
        LETTER
            .replace_all(&NUM.replace_all(&v, "0"), "A")
            .into_owned(),
    )
}
/// 同侧对齐且格式相同的键值对连续出现四次以上，首末行还须与正文分开。
pub(super) fn labels(s: &Source, excluded: &[Box4]) -> Vec<Candidate> {
    if s.lines.len() < 8 {
        return vec![];
    }
    let heights = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && l.text.chars().any(ucd::is_digit))
        .map(|l| {
            if l.effective_height == 0. {
                height(l.bbox)
            } else {
                l.effective_height
            }
        })
        .collect::<Vec<_>>();
    if heights.len() < 4 {
        return vec![];
    }
    let em = median(heights);
    if em <= 0. {
        return vec![];
    }
    let all = bands(&s.lines, [0., 0., s.size[0], s.size[1]], 0.34 * em, 0.);
    let shapes = all
        .iter()
        .map(|row| label_shape(row, em))
        .collect::<Vec<_>>();
    let mut out = vec![];
    let mut cursor = 0;
    for (i, shape) in shapes.iter().enumerate() {
        if i < cursor || shape.is_none() || i + 3 >= all.len() {
            continue;
        }
        let first = &all[i];
        let pitch = all[i + 1].y() - first.y();
        if !(1.65 * em..=3. * em).contains(&pitch) {
            continue;
        }
        let mut end = i + 1;
        while end < all.len()
            && shapes[end] == *shape
            && (all[end].y() - first.y() - (end - i) as f64 * pitch).abs() <= 0.17 * pitch
            && [0, 2]
                .iter()
                .all(|&j| (all[end].b[j] - first.b[j]).abs() <= 0.24 * em)
        {
            end += 1
        }
        if end - i < 4 {
            continue;
        }
        cursor = end;
        if i > 0 && first.y() - all[i - 1].y() < 1.35 * pitch
            || end < all.len() && all[end].y() - all[end - 1].y() < 1.35 * pitch
        {
            continue;
        }
        let b = expand(union(all[i..end].iter().map(|v| v.b)).unwrap(), 0.12 * em);
        if blocked(b, excluded, 0.15)
            || s.drawings
                .iter()
                .any(|d| geo::overlap(d.bbox, b, false) >= 0.5)
        {
            continue;
        }
        out.push(Candidate {
            line_indices: all[i..end]
                .iter()
                .flat_map(|v| &v.lines)
                .map(|l| l.source_index)
                .collect(),
            verification: Some(Verification {
                verified_region_rows: end - i,
                ..Default::default()
            }),
            ..Candidate::horizontal(b, 80.)
        })
    }
    out
}
