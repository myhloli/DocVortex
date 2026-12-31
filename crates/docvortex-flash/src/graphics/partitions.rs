//! 从画框、图例色块、印刷坐标轴与原始路径确认互不重叠的图件分区。
use super::*;
use geo::area;
use lines::merge::intersects;

/// 分区要求整行字墨位于外框内，越界或反向框都不认领。
fn inside(b: Box4, r: Box4) -> bool {
    (0..2).all(|i| r[i] <= b[i] && b[i] <= b[i + 2] && b[i + 2] <= r[i + 2])
}
/// 在由两条嵌套矩形组成的粗框中定位白底、描边相邻的角部图例。
fn insets(s: &Source) -> Vec<(Box4, Box4)> {
    let mut out = vec![];
    for frame in &s.snap.paths {
        let [a, b] = frame.rectangle_bboxes.as_slice() else {
            continue;
        };
        let (outer, inner) = if area(*a) >= area(*b) {
            (*a, *b)
        } else {
            (*b, *a)
        };
        let widths = [
            inner[0] - outer[0],
            inner[1] - outer[1],
            outer[2] - inner[2],
            outer[3] - inner[3],
        ];
        let min = widths.into_iter().reduce(f64::min).unwrap();
        let t = widths.into_iter().reduce(f64::max).unwrap();
        if area(outer) < 0.35 * s.size[0] * s.size[1]
            || min <= 0.
            || t > 2. * min
            || t > 0.025 * side(outer)
        {
            continue;
        }
        for pair in s.snap.paths.windows(2) {
            let (p, o) = (&pair[0], &pair[1]);
            if !p.fill_visible
                || p.fill_rgba.is_none_or(|c| c.iter().any(|&v| v < 245))
                || !o.stroke_visible
                || p.segment_count != o.segment_count
                || p.bbox.iter().zip(o.bbox).any(|(a, b)| (a - b).abs() > t)
            {
                continue;
            }
            let b = geo::intersection(p.bbox, outer);
            if (0.015 * area(outer)..=0.35 * area(outer)).contains(&area(b))
                && (b[0] == outer[0] || b[2] == outer[2])
                && (b[1] == outer[1] || b[3] == outer[3])
            {
                out.push((outer, b))
            }
        }
    }
    out
}
/// 量化色块与文字的横向起点，同一位置至少四个不同高度才构成图例列。
fn paired(s: &Source, region: Box4, horizontal: bool) -> bool {
    let labels = s
        .lines
        .iter()
        .filter(|l| (!horizontal || l.angle == 0) && inside(l.ink(), region))
        .collect::<Vec<_>>();
    if labels.len() < 4 {
        return false;
    }
    let em = median(labels.iter().map(|l| l.em_height).collect());
    if em <= 0. {
        return false;
    }
    let marks = s
        .snap
        .paths
        .iter()
        .map(|p| p.bbox)
        .filter(|&r| {
            inside(r, region)
                && (0.3 * em..=8. * em).contains(&width(r))
                && height(r) > 0.
                && height(r) <= 2.5 * em
        })
        .collect::<Vec<_>>();
    let bin = |v: f64| (v / (0.7 * em)).round_ties_even() as i64;
    let mut pairs = HashMap::new();
    for l in labels {
        let b = l.ink();
        for r in &marks {
            if (-0.1 * em..=2. * em).contains(&(b[0] - r[2]))
                && (r[1] + r[3] - b[1] - b[3]).abs() <= em
            {
                let rows = pairs
                    .entry((bin(r[0]), bin(b[0])))
                    .or_insert_with(HashSet::new);
                rows.insert(bin(b[1] + b[3]));
                if rows.len() >= 4 {
                    return true;
                }
            }
        }
    }
    false
}
/// 排除图例后四个象限均应有足够多的局部笔画，避免把整页装饰边当作图。
fn distributed(s: &Source, outer: Box4, inset: Box4) -> bool {
    let mut cells = [0; 4];
    for p in &s.snap.paths {
        let b = p.bbox;
        if inside(b, outer)
            && !inside(b, inset)
            && p.stroke_visible
            && width(b) < 0.12 * width(outer)
            && height(b) < 0.12 * height(outer)
        {
            let i = usize::from(cx(b) >= cx(outer)) + 2 * usize::from(cy(b) >= cy(outer));
            cells[i] += 1;
        }
    }
    cells.into_iter().all(|n| n >= 12)
}
/// 从主图两侧寻找左右端点一致且垂直间距足够的成对细横线。
fn panels(s: &Source, core: Box4, em: f64) -> Vec<Box4> {
    let mut out = vec![];
    for right in [false, true] {
        let mut edges = s
            .drawings
            .iter()
            .filter(|d| d.orientation == Orientation::Horizontal)
            .map(|d| d.bbox)
            .filter(|&r| {
                let gap = if right {
                    r[0] - core[2]
                } else {
                    core[0] - r[2]
                };
                width(r) >= 7. * em
                    && height(r) <= 0.3 * em
                    && (core[1] - em..=core[3] + em).contains(&r[1])
                    && gap > 0.
                    && gap <= 3. * em
            })
            .collect::<Vec<_>>();
        edges.sort_by(|a, b| a[1].total_cmp(&b[1]));
        for (i, top) in edges.iter().enumerate() {
            if let Some(bottom) = edges[i + 1..]
                .iter()
                .find(|b| (top[0] - b[0]).abs().max((top[2] - b[2]).abs()) <= 0.25 * em)
                && bottom[1] - top[3] >= 5. * em
            {
                let b = [
                    top[0].min(bottom[0]) - 0.55 * em,
                    top[1],
                    top[2].max(bottom[2]) + 0.55 * em,
                    bottom[3],
                ];
                if let Some(b) = geo::clip(Some(b), s.size) {
                    out.push(b)
                }
            }
        }
    }
    out
}
/// 轨道两侧需要相同文字、等间距和相近中心位置，且总跨度至少为框长的六成。
fn matching(first: &mut [&Item], second: &mut [&Item], axis: usize, frame: Box4) -> bool {
    if first.len() < 4
        || first.len() != second.len()
        || first
            .iter()
            .map(|l| l.text.trim_matches(ucd::is_space))
            .collect::<HashSet<_>>()
            .len()
            < 4
    {
        return false;
    }
    let mid = |l: &Item| geo::center(l.ink())[axis];
    let span = |l: &Item| l.ink()[axis + 2] - l.ink()[axis];
    first.sort_by(|a, b| mid(a).total_cmp(&mid(b)));
    second.sort_by(|a, b| mid(a).total_cmp(&mid(b)));
    let extent = mid(first.last().unwrap()) - mid(first[0]);
    let stride = extent / (first.len() - 1) as f64;
    extent >= 0.6 * (frame[axis + 2] - frame[axis])
        && first
            .windows(2)
            .all(|p| (mid(p[1]) - mid(p[0]) - stride).abs() <= 0.15 * stride)
        && first.iter().zip(second).all(|(a, b)| {
            a.text.trim_matches(ucd::is_space) == b.text.trim_matches(ucd::is_space)
                && (mid(a) - mid(b)).abs() <= 0.12 * stride
                && span(a).max(span(b)) <= 0.5 * stride
        })
}
/// 地图索引边带须颜色一致、四角闭合且所有外围标签可在对侧找到对应项。
fn printed(s: &Source, frame: Box4) -> Box4 {
    let t = 0.0001 * side(frame);
    let mut groups = indexmap::IndexMap::<_, [Vec<Box4>; 4]>::new();
    for p in &s.snap.paths {
        let (Some(color), [r]) = (p.fill_rgba, p.rectangle_bboxes.as_slice()) else {
            continue;
        };
        if !p.fill_visible || color[3] != 255 {
            continue;
        }
        for i in 0..2 {
            let j = 1 - i;
            let w = r[i + 2] - r[i];
            if r[j] > frame[j] + t
                || r[j + 2] < frame[j + 2] - t
                || w <= t
                || w > 0.07 * (frame[i + 2] - frame[i])
            {
                continue;
            }
            for side in 0..2 {
                if (r[i + 2 * (1 - side)] - frame[i + 2 * side]).abs() <= t {
                    let v = &mut groups.entry(color).or_default()[i * 2 + side];
                    if !v.contains(r) {
                        v.push(*r)
                    }
                }
            }
        }
    }
    for bands in groups.into_values() {
        if bands.iter().any(|v| v.len() != 1) {
            continue;
        }
        let bands = bands.map(|v| v[0]);
        let outer = bands.into_iter().fold(frame, geo::union_pair);
        if (0..2).any(|x| {
            (0..2).any(|y| {
                let [l, r] = [[outer[0], frame[0]], [frame[2], outer[2]]][x];
                let [top, bottom] = [[outer[1], frame[1]], [frame[3], outer[3]]][y];
                let b = [l, top, r, bottom];
                !inside(b, bands[x]) && !inside(b, bands[2 + y])
            })
        }) {
            continue;
        }
        let exterior = s
            .lines
            .iter()
            .filter(|l| intersects(l.ink(), outer) && !inside(l.ink(), frame))
            .collect::<Vec<_>>();
        let [mut a, mut b, mut c, mut d] = bands.map(|r| {
            exterior
                .iter()
                .copied()
                .filter(|l| inside(l.ink(), r))
                .collect::<Vec<_>>()
        });
        let mut count = HashMap::<i64, i64>::new();
        for l in &exterior {
            *count.entry(l.source_index).or_default() += 1
        }
        for l in a.iter().chain(&b).chain(&c).chain(&d) {
            *count.entry(l.source_index).or_default() -= 1
        }
        if count.values().all(|v| *v == 0)
            && matching(&mut a, &mut b, 1, frame)
            && matching(&mut c, &mut d, 0, frame)
        {
            return outer;
        }
    }
    frame
}
/// 所有候选都不得与已确认区域重叠。任一行跨框或被重复认领都取消整组。
fn emit(s: &Source, boxes: &[Box4], protected: &[Box4]) -> Result<Option<Blocks>> {
    if boxes
        .iter()
        .any(|&b| protected.iter().any(|&r| intersects(b, r)))
    {
        return Ok(None);
    }
    let mut blocks = vec![];
    let mut claims = Ids::new();
    for &b in boxes {
        let members = s
            .lines
            .iter()
            .filter(|l| intersects(l.ink(), b))
            .collect::<Vec<_>>();
        if members.is_empty()
            || members
                .iter()
                .any(|l| claims.contains(&l.source_index) || !inside(l.ink(), b))
        {
            return Ok(None);
        }
        claims.extend(members.iter().map(|l| l.source_index));
        let mut block =
            json!({"type":"image","bbox":b,"angle":0,"content":content(&members,s.size,true)?});
        lines::retain_members(&mut block, members.into_iter(), s.roles.diagnostics);
        blocks.push(block)
    }
    Ok(Some((blocks, claims)))
}
/// 区域先要有完整轮廓路径，再查找四条同范围的轴对齐印刷线段。
fn outline(s: &Source, core: Box4, t: f64) -> Option<Box4> {
    s.snap.paths.iter().find_map(|p| {
        let b = p.bbox;
        if p.form_depth != 0
            || !p.stroke_visible
            || !(4..=6).contains(&p.segment_count)
            || area(b) < 0.75 * area(core)
            || !inside(b, expand(core, t))
        {
            return None;
        }
        (0..2)
            .all(|i| {
                let o = if i == 0 {
                    Orientation::Vertical
                } else {
                    Orientation::Horizontal
                };
                [b[i], b[i + 2]].iter().all(|&x| {
                    s.drawings.iter().any(|d| {
                        d.orientation == o
                            && d.bbox[i] <= x + t
                            && d.bbox[i + 2] >= x - t
                            && (d.bbox[1 - i] - b[1 - i]).abs() <= t
                            && (d.bbox[3 - i] - b[3 - i]).abs() <= t
                    })
                })
            })
            .then_some(b)
    })
}
/// 只有框顶上方存在唯一居中标题时才吸收标题。
fn heading(s: &Source, b: Box4) -> Box4 {
    let mut heads = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && l.semantic_type.is_none())
        .map(Item::ink)
        .filter(|&r| {
            r[0] >= b[0]
                && r[2] <= b[2]
                && (0.0..=2. * height(r)).contains(&(b[1] - r[3]))
                && (cx(r) - cx(b)).abs() <= 0.1 * width(b)
        });
    match (heads.next(), heads.next()) {
        (Some(r), None) => geo::union_pair(b, r),
        _ => b,
    }
}
/// 侧栏中没有外框的图例依赖足够长的线段分量和邻近短标签。
fn unframed(s: &Source, rail: Box4, panels: &[Box4]) -> Vec<Box4> {
    let free = s
        .lines
        .iter()
        .filter(|l| inside(l.ink(), rail) && !panels.iter().any(|&b| inside(l.ink(), b)))
        .collect::<Vec<_>>();
    if free.is_empty() {
        return vec![];
    }
    let em = median(free.iter().map(|l| l.em_height).collect());
    let mut residual = free.iter().map(|l| l.ink()).collect::<Vec<_>>();
    residual.sort_by(|a, b| b[3].total_cmp(&a[3]));
    let mut out = vec![];
    for ids in paths::components(&s.drawings, (0.75 * em).max(2.)) {
        if ids.len() < 5 {
            continue;
        }
        let component = union(ids.iter().map(|&i| s.drawings[i].bbox)).unwrap();
        if !inside(component, rail)
            || width(component) < 0.55 * width(rail)
            || panels.iter().any(|&r| intersects(r, component))
        {
            continue;
        }
        let mut b = component;
        for &r in &residual {
            if r[3] >= b[1] - 2. * em && r[1] <= b[3] + 2. * em {
                b = geo::union_pair(b, r)
            }
        }
        if residual
            .iter()
            .all(|&r| !intersects(r, b) || width(r) < 0.72 * width(component))
            && !panels.iter().any(|&r| intersects(b, r))
        {
            out.push(b)
        }
    }
    out
}
/// 寻找纵向堆放的两个独立图例，优先包含同一轨道内的第三个无框图例。
fn companions(s: &Source, cores: &[Box4], protected: &[Box4]) -> Result<Blocks> {
    let page = s.size[0] * s.size[1];
    let t = 0.002 * s.size[0].min(s.size[1]);
    for &core in cores.iter().filter(|&&b| area(b) >= 0.35 * page) {
        let Some(body) = outline(s, core, t) else {
            continue;
        };
        for left in [false, true] {
            let sides = cores
                .iter()
                .copied()
                .filter(|&r| {
                    (if left { r[2] < body[0] } else { r[0] > body[2] })
                        && body[1] <= r[1]
                        && r[1] <= r[3]
                        && r[3] <= body[3]
                        && (0.01 * page..=0.2 * area(body)).contains(&area(r))
                })
                .filter_map(|r| Some((r, geo::union_pair(r, outline(s, r, t)?))))
                .collect::<Vec<_>>();
            for (i, &(u, a)) in sides.iter().enumerate() {
                for &(v, b) in &sides[i + 1..] {
                    let w = width(u).min(width(v));
                    if (u[0] - v[0]).abs().max((u[2] - v[2]).abs()) > 0.15 * w
                        || intersects(a, b)
                        || ![a, b].iter().any(|&r| paired(s, r, false))
                    {
                        continue;
                    }
                    let panels = [heading(s, a), heading(s, b)];
                    let rail = [
                        (u[0].min(v[0]) - 0.18 * w).max(0.),
                        body[1],
                        (u[2].max(v[2]) + 0.18 * w).min(s.size[0]),
                        body[3],
                    ];
                    let boxes = [body, panels[0], panels[1]];
                    if boxes
                        .iter()
                        .enumerate()
                        .any(|(i, &r)| boxes[i + 1..].iter().any(|&o| intersects(r, o)))
                    {
                        continue;
                    }
                    for p in unframed(s, rail, &panels) {
                        if let Some(found) = emit(s, &[body, panels[0], panels[1], p], protected)? {
                            return Ok(found);
                        }
                    }
                    if let Some(found) = emit(s, &boxes, protected)? {
                        return Ok(found);
                    }
                }
            }
        }
    }
    Ok(Default::default())
}
/// 优先确认一体化内嵌图例，其次处理侧置面板与独立分区。
pub(crate) fn build(s: &Source, cores: &[Box4], existing: &[Box4]) -> Result<Blocks> {
    if s.snap.paths.len() < 96 || s.lines.len() < 16 {
        return Ok(Default::default());
    }
    let mut protected = s.snap.trusted.clone();
    protected.extend_from_slice(existing);
    for (frame, inset) in insets(s) {
        if paired(s, inset, true) && distributed(s, frame, inset) {
            let expanded = printed(s, frame);
            for b in std::iter::once(expanded).chain((expanded != frame).then_some(frame)) {
                if let Some(out) = emit(s, &[b], &protected)? {
                    return Ok(out);
                }
            }
        }
    }
    for &core in cores {
        if area(core) < 0.2 * s.size[0] * s.size[1] {
            continue;
        }
        let heights = s
            .lines
            .iter()
            .filter(|l| inside(l.ink(), core))
            .map(|l| l.em_height)
            .collect::<Vec<_>>();
        if heights.len() < 12 {
            continue;
        }
        let em = median(heights);
        for panel in panels(s, core, em) {
            if !paired(s, panel, true) {
                continue;
            }
            let mut padded = expand(core, 1.2 * em);
            if panel[0] >= core[2] {
                padded[2] = padded[2].min(panel[0])
            } else {
                padded[0] = padded[0].max(panel[2])
            }
            let body = s
                .lines
                .iter()
                .map(Item::ink)
                .filter(|&b| intersects(b, core) && inside(b, padded))
                .fold(core, geo::union_pair);
            if !intersects(body, panel)
                && let Some(out) = emit(s, &[body, panel], &protected)?
            {
                return Ok(out);
            }
        }
    }
    companions(s, cores, &protected)
}
