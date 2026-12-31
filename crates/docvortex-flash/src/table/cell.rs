//! 单元格独立判断书写方向和换行，字符身份可供后续脚标与样式物化。
use super::text::{Part, line_parts};
use super::*;
use docvortex_common::content::text::resolve_text_line_boundary;
/// 同一基线两处邻字必须同时证明异常方向字形的朝向，不能按数量投票。
fn supports(glyphs: &[&Glyph], angle: i32) -> bool {
    let anchors = glyphs
        .iter()
        .filter(|g| g.writing_angle == Some(angle))
        .filter_map(|g| {
            Some((
                geo::rotate(g.bbox, [0.; 2], angle),
                geo::rotate_point(g.origin?, [0.; 2], angle),
            ))
        })
        .collect::<Vec<_>>();
    if anchors.len() < 2 {
        return false;
    }
    let scale = median(anchors.iter().map(|x| height(x.0)).collect());
    for g in glyphs {
        if g.writing_angle == Some(angle) {
            continue;
        }
        let Some(p) = g.origin else { return false };
        if g.writing_angle
            .is_some_and(|a| (a - angle).rem_euclid(360) != 180)
        {
            return false;
        }
        let b = geo::rotate(g.bbox, [0.; 2], angle);
        let p = geo::rotate_point(p, [0.; 2], angle);
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        let mut sides = vec![];
        for &(other, q) in &anchors {
            if (p[1] - q[1]).abs() <= 0.15 * scale
                && (other[0] - b[2]).max(b[0] - other[2]) <= 2. * scale
            {
                lo = lo.min(q[0]);
                hi = hi.max(q[0]);
                sides.push(geo::center(other)[1] - q[1]);
            }
        }
        if sides.len() < 2 || hi - lo < 0.5 * scale {
            return false;
        }
        let center = geo::center(b)[1] - p[1];
        let side = median(sides);
        if center * side <= 0. || (center - side).abs() > 0.6 * scale {
            return false;
        }
    }
    true
}
/// 批量分配后，只有唯一可证明的朝向才进入单元格物化。
pub(super) fn direction(glyphs: &[&Glyph]) -> Option<i32> {
    let Some(first) = glyphs.first() else {
        return Some(0);
    };
    if glyphs
        .iter()
        .all(|x| x.writing_angle == first.writing_angle)
    {
        return first.writing_angle;
    }
    let mut choices = glyphs
        .iter()
        .filter_map(|g| g.writing_angle)
        .collect::<HashSet<_>>()
        .into_iter()
        .filter(|&v| supports(glyphs, v));
    let a = choices.next()?;
    choices.next().is_none().then_some(a)
}
/// 只让经墨迹校正的连接标点继承紧邻字母数字的视觉行，不移动其横坐标。
pub(crate) fn connectors(glyphs: &mut [Glyph]) {
    if !glyphs
        .iter()
        .any(|g| g.calibrated_connector && g.origin.is_some())
    {
        return;
    }
    let by_source = glyphs
        .iter()
        .enumerate()
        .map(|(i, g)| (g.source_index, i))
        .collect::<HashMap<_, _>>();
    for i in 0..glyphs.len() {
        let mark = &glyphs[i];
        let Some(p) = mark.origin.filter(|_| mark.calibrated_connector) else {
            continue;
        };
        for id in [
            mark.source_index.checked_sub(1),
            mark.source_index.checked_add(1),
        ]
        .into_iter()
        .flatten()
        {
            let Some(&j) = by_source.get(&id) else {
                continue;
            };
            let g = &glyphs[j];
            let Some(q) = g
                .origin
                .filter(|_| !g.text.is_empty() && g.text.chars().all(alnum))
            else {
                continue;
            };
            let (l, r) = if id < mark.source_index {
                (g, mark)
            } else {
                (mark, g)
            };
            if r.explicit_space_before || r.explicit_break_before || l.bbox[0] >= r.bbox[0] {
                continue;
            }
            let b = g.bbox;
            let h = height(b);
            if h > 0.
                && height(mark.bbox) < 0.4 * h
                && mark.bbox[1] >= b[3] - 0.1 * h
                && mark.bbox[3] <= b[3] + 0.5 * h
                && (p[1] - q[1]).abs() <= 0.25 * h
                && (-0.4 * h..=0.25 * h).contains(&(r.bbox[0] - l.bbox[2]))
            {
                let row = g.visual_row;
                glyphs[i].bbox[1] = b[1];
                glyphs[i].bbox[3] = b[3];
                glyphs[i].visual_row = row;
                break;
            }
        }
    }
}
/// 将视觉行中的索引分量反投影到单元内部，保留原字形编号作为平局依据。
fn visual(row: &[usize], g: &[Glyph], h: f64) -> Option<Vec<Vec<usize>>> {
    let groups = kernel::visual_rows(
        row.iter().map(|&i| g[i].bbox).collect(),
        row.iter().map(|&i| g[i].glyph_id).collect(),
        h,
    )?;
    Some(
        groups
            .into_iter()
            .map(|v| v.into_iter().map(|i| row[i]).collect())
            .collect(),
    )
}
/// 某一邻列的大字可能跨两行，仅在本格内能找到完整独立基线时才允许拆分。
fn split(row: &[usize], g: &[Glyph], h: f64, bbox: Option<Box4>) -> Option<Vec<Vec<usize>>> {
    if row.len() < 2 {
        return None;
    }
    let origin = g[row[0]].origin?[1];
    if row.iter().any(|&i| g[i].origin.is_none())
        || row.iter().all(|&i| g[i].origin.unwrap()[1] == origin)
    {
        return None;
    }
    let local = visual(row, g, h)?;
    if local.len() < 2 {
        return None;
    }
    let mut heights = vec![];
    let mut baselines = vec![];
    for line in &local {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for &i in line {
            let y = geo::center(g[i].bbox)[1];
            lo = lo.min(y);
            hi = hi.max(y)
        }
        if hi - lo > 0.3 * h {
            return None;
        }
        heights.push(median(line.iter().map(|&i| height(g[i].bbox)).collect()));
        baselines.push(median(
            line.iter().map(|&i| g[i].origin.unwrap()[1]).collect(),
        ));
    }
    let high = heights.iter().copied().reduce(f64::max)?;
    if heights.iter().any(|&v| v < 2. / 3. * high)
        || baselines.windows(2).any(|w| w[1] - w[0] < 0.8 * high)
    {
        return None;
    }
    for (i, w) in local.windows(2).enumerate() {
        let (a, b) = (&w[0], &w[1]);
        let similar = heights[i].min(heights[i + 1]) >= 0.85 * high;
        if a.len().min(b.len()) >= 2 && similar {
            continue;
        }
        let u = g[a[0]].bbox;
        let v = g[b[0]].bbox;
        if let Some(cell) = bbox
            && similar
            && a.len() >= 2
            && b.len() == 1
            && v[0] < u[0]
            && baselines[i + 1] - baselines[i] >= high
        {
            let upper = union(a.iter().map(|&i| g[i].bbox));
            let offset = v[0] - cell[0];
            let width = width(v);
            if v[1] >= upper[3]
                && (-0.5 * width..=1.5 * high).contains(&offset)
                && cell[2] - upper[2] <= offset.max(0.) + 1.1 * width
            {
                continue;
            }
        }
        let (left, right) = if u[0] <= v[0] { (a, v) } else { (b, u) };
        if geo::center(right)[0] >= union(left.iter().map(|&i| g[i].bbox))[2] {
            return None;
        }
    }
    Some(local)
}
pub(super) struct Layout {
    pub g: Vec<Glyph>,
    pub rows: Vec<Vec<usize>>,
    pub h: f64,
    pub angle: i32,
}
/// 旋转单元按本地字高重新分行。未旋转单元首先继承原始视觉行，再处理跨行连接。
pub(super) fn layout(input: &[&Glyph], mut h: f64, bbox: Option<Box4>) -> Option<Layout> {
    let angle = direction(input)?;
    let mut g = input.iter().map(|&v| v.clone()).collect::<Vec<_>>();
    let rows = if angle == 0 {
        connectors(&mut g);
        let groups = kernel::cell_visual_groups(
            g.iter().map(|x| x.bbox).collect(),
            g.iter().map(|x| x.glyph_id).collect(),
            g.iter().map(|x| x.visual_row as i64).collect(),
            h,
        )?;
        let mut rows = vec![];
        for row in groups {
            if let Some(parts) = split(&row, &g, h, bbox) {
                rows.extend(parts)
            } else {
                rows.push(row)
            }
        }
        rows
    } else {
        for x in &mut g {
            x.bbox = geo::rotate(x.bbox, [0.; 2], angle);
            x.advance_bbox = x.advance_bbox.map(|b| geo::rotate(b, [0.; 2], angle))
        }
        h = median(g.iter().map(|v| height(v.bbox)).collect());
        let rows = visual(&(0..g.len()).collect::<Vec<_>>(), &g, h)?;
        for (i, row) in rows.iter().enumerate() {
            for &j in row {
                g[j].visual_row = i
            }
        }
        rows
    };
    Some(Layout { g, rows, h, angle })
}
/// 物理格边强制换行的英文编号在上下两行共享中轴时保持连续。
fn wraps(previous: &str, next: &str, a: &[&Glyph], b: &[&Glyph], cell: Box4) -> bool {
    if !previous.starts_with(|c: char| c.is_ascii_uppercase())
        || !previous
            .chars()
            .chain(next.chars())
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        || !next.chars().any(|c| c.is_ascii_digit())
    {
        return false;
    }
    let first = b
        .iter()
        .min_by(|l, r| l.bbox[0].total_cmp(&r.bbox[0]))
        .unwrap()
        .bbox;
    let w = width(first);
    let upper = union(a.iter().map(|g| g.bbox));
    let lower = union(b.iter().map(|g| g.bbox));
    w > 0.
        && (upper[0] - cell[0]).max(cell[2] - upper[2]) <= 1.1 * w
        && (first[0] - upper[0]).min(upper[2] - lower[2]) >= 0.5 * w
}
/// 空间换行中的小数、数量范围和单位连续拼接，普通词法边界委托公共文本模块。
pub(crate) fn separator(total: &str, previous: &str, next: &str) -> &'static str {
    let s = resolve_text_line_boundary(total, next).1;
    if s.is_empty() {
        return s;
    }
    let prev = previous.trim_matches(ucd::is_space);
    let next = next.trim_matches(ucd::is_space);
    if matches!(prev, "-" | "−" | "=" | "＝") || matches!(next, "-" | "−" | "=" | "＝") {
        return "";
    }
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new("[A-Za-z]{3,}").unwrap());
    static DEC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9]\.[0-9]+$").unwrap());
    static UNIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new("[0-9][A-Za-zµμ]+/[A-Za-z]$").unwrap());
    static TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new("^[a-zµμ]+[0-9²³]+$").unwrap());
    if let Some(head) = next.chars().next().filter(|&c| ucd::is_decimal(c))
        && let Some(last) = prev.chars().next_back()
    {
        if matches!(last, '~' | '～')
            || matches!(last, '.' | '+') && prev.chars().rev().nth(1).is_some_and(ucd::is_decimal)
        {
            return "";
        }
        if matches!(last, ',' | ';') {
            return if WORD.is_match(prev) { s } else { "" };
        }
        if ucd::is_decimal(last)
            && (!last.is_ascii()
                || !head.is_ascii()
                || next.bytes().all(|c| c.is_ascii_digit())
                    && (next.len() == 1 || DEC.is_match(prev)))
        {
            return "";
        }
    }
    if UNIT.is_match(prev) && TAIL.is_match(next) {
        return "";
    }
    s
}
/// 生成单元格文字片段与逐段来源。删除软连字符时仍保留原字符的索引。
pub(super) fn parts(input: &[&Glyph], h: f64, cell: Option<Box4>) -> Option<Vec<Part>> {
    if input.is_empty() {
        return Some(vec![]);
    }
    let layout = layout(input, h, cell)?;
    let cell = cell.map(|v| geo::rotate(v, [0.; 2], layout.angle));
    let mut parts = Vec::<Part>::new();
    let mut total = String::new();
    let mut previous = String::new();
    let mut last = vec![];
    for ids in &layout.rows {
        let mut row = ids.iter().map(|&i| &layout.g[i]).collect::<Vec<_>>();
        row.sort_by(|l, r| {
            (l.bbox[0], l.bbox[1], l.glyph_id)
                .partial_cmp(&(r.bbox[0], r.bbox[1], r.glyph_id))
                .unwrap()
        });
        let row_parts = line_parts(&row, layout.h, Some(layout.angle));
        let text = row_parts
            .iter()
            .map(|(s, _)| s.as_str())
            .collect::<String>();
        if text.is_empty() {
            continue;
        }
        if !total.is_empty() && !total.ends_with(ucd::is_space) && !text.starts_with(ucd::is_space)
        {
            if total.ends_with('\u{ad}') {
                total.pop();
                parts.iter_mut().rev().find(|v| !v.0.is_empty())?.0.pop();
            } else {
                let sep = separator(&total, &previous, &text);
                if !sep.is_empty() && !cell.is_some_and(|b| wraps(&previous, &text, &last, &row, b))
                {
                    parts.push((sep.into(), None));
                    total.push_str(sep);
                }
            }
        }
        parts.extend(row_parts);
        total.push_str(&text);
        previous = text;
        last = row
    }
    Some(parts)
}
