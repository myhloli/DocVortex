//! 签名和位图也要经过容器竞争。先识别真实拼片、阴影和覆盖关系，再按面积分配内部文字。
use super::*;
use geo::{area, overlap};
pub(crate) mod composites;
pub(crate) mod repaint;
type Spec = (Box4, Option<usize>);
const MIN_AREA: f64 = 0.0038;
/// 大幅底图前存在多行原生正文时保留文字，不让背景抢占正文。
pub(crate) fn background(s: &Source, b: Box4) -> bool {
    if area(b) < 0.6 * s.size[0] * s.size[1] {
        return false;
    }
    let mut long = 0;
    let mut total = 0;
    for l in s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && overlap(l.bbox, b, false) >= 0.9)
    {
        let n = l.text.chars().count();
        total += n;
        long += usize::from(n >= 12)
    }
    long >= 8 && total >= 300
}
/// 合并同宽的连续纵向切片，必须满足覆盖率、宽度及页面占比，不合格时保留每个原件。
pub(crate) fn tiles(boxes: Vec<Box4>, [w, h]: Size) -> Vec<Box4> {
    if boxes.len() < 3 || w <= 0. || h <= 0. {
        return boxes;
    }
    let t = (0.002 * w).max(0.75);
    let mut order = (0..boxes.len()).collect::<Vec<_>>();
    let key = |i: usize| [0, 2, 1].map(|a| boxes[i][a]);
    order.sort_by(|&i, &j| key(i).partial_cmp(&key(j)).unwrap());
    let mut groups: Vec<Vec<usize>> = vec![];
    for i in order {
        if let Some(g) = groups.iter_mut().find(|g| {
            [0, 2].iter().all(|&a| {
                (boxes[i][a] - median(g.iter().map(|&j| boxes[j][a]).collect())).abs() <= t
            })
        }) {
            g.push(i)
        } else {
            groups.push(vec![i])
        }
    }
    let mut merged = vec![];
    let mut consumed = HashSet::<usize>::new();
    for mut group in groups {
        group.sort_by(|&i, &j| {
            boxes[i][1]
                .total_cmp(&boxes[j][1])
                .then(boxes[i][3].total_cmp(&boxes[j][3]))
        });
        for segment in group.chunk_by(|&i, &j| {
            let (a, b) = (boxes[i], boxes[j]);
            b[1] - a[3] <= (0.5 * height(a).max(height(b))).max(1.)
        }) {
            if segment.len() < 3 {
                continue;
            }
            let b = union(segment.iter().map(|&i| boxes[i])).unwrap();
            let covered = table::grid::sum(segment.iter().map(|&i| height(boxes[i]).max(0.)));
            if area(b) / (w * h) < MIN_AREA
                || width(b) < 0.12 * w
                || width(b) > 0.9 * w
                || covered / height(b).max(0.1) < 0.9
            {
                continue;
            }
            merged.push(b);
            consumed.extend(segment)
        }
    }
    merged.extend(
        boxes
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !consumed.contains(i))
            .map(|(_, b)| b),
    );
    merged.sort_by(by_position);
    merged
}
/// 去重接近等大的嵌套照片；已确认有层次关系或夹带文字时保留双方。
fn photos(s: &Source, boxes: Vec<Box4>, excluded: &[Box4]) -> Vec<Box4> {
    let mut consumed = HashSet::new();
    for (i, &b) in boxes.iter().enumerate() {
        if side(b) <= 0. {
            continue;
        }
        for (j, &r) in boxes.iter().enumerate() {
            if i == j
                || area(r) >= area(b)
                || s.raster.composites.iter().any(|v| {
                    v.bbox == b
                        && (v.occluded_inner_bboxes.contains(&r)
                            || v.raster_pair.is_some_and(|p| p.0 == r))
                })
            {
                continue;
            }
            if overlap(r, b, false) < 0.999
                || area(r) / area(b) < 0.85
                || !(0..2).all(|k| {
                    let t = 0.08 * (b[k + 2] - b[k]);
                    (0.0..=t).contains(&(r[k] - b[k])) && (0.0..=t).contains(&(b[k + 2] - r[k + 2]))
                })
            {
                continue;
            }
            if excluded.iter().any(|&v| overlap(b, v, true) >= 0.5) {
                break;
            }
            if s.lines.iter().any(|l| {
                let p = geo::center(l.bbox);
                geo::contains(b, p) && !geo::contains(r, p)
            }) {
                continue;
            }
            consumed.insert(j);
        }
    }
    boxes
        .into_iter()
        .enumerate()
        .filter(|(i, _)| !consumed.contains(i))
        .map(|(_, b)| b)
        .collect()
}
/// 同一视觉行中，只有一个紧贴两侧图边的分离文字片段可以串接相邻两图。
fn gap<'a>(s: &'a Source, a: Box4, b: Box4, taken: &Ids, em: f64) -> Option<&'a Item> {
    let x = height(a).max(0.1);
    let y = height(b).max(0.1);
    if x.max(y) / x.min(y) > 1.25
        || geo::axis_overlap(a, b, 1, false) / x.min(y) < 0.8
        || !(0.0..=1.5 * em).contains(&(b[0] - a[2]))
    {
        return None;
    }
    let t = (0.25 * em).max(0.5);
    let band = [a[2] - t, a[1].max(b[1]) - t, b[0] + t, a[3].min(b[3]) + t];
    let mut members = s.lines.iter().filter(|l| {
        !taken.contains(&l.source_index)
            && l.angle == 0
            && l.split_from_row
            && l.visual_row_id.is_some()
            && geo::contains(band, geo::center(l.bbox))
    });
    let l = members.next()?;
    (members.next().is_none() && (l.bbox[0] - a[2]).abs() <= t && (l.bbox[2] - b[0]).abs() <= t)
        .then_some(l)
}
/// 只接纳至少三张图、每个间隙均来自同一文字行且无额外正文进入的连通组。
fn inline(s: &Source, boxes: &[Box4], excluded: &[Box4], taken: &Ids) -> Vec<Spec> {
    if boxes.len() < 3 {
        return boxes.iter().map(|&b| (b, None)).collect();
    }
    let heights = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && !taken.contains(&l.source_index))
        .map(|l| l.height(l.bbox))
        .collect::<Vec<_>>();
    let em = if heights.is_empty() {
        1.
    } else {
        median(heights)
    };
    let mut edges = vec![vec![]; boxes.len()];
    let mut gaps = HashMap::new();
    for (i, &a) in boxes.iter().enumerate() {
        for (j, &b) in boxes.iter().enumerate() {
            if a[0] < b[0]
                && let Some(l) = gap(s, a, b, taken, em)
            {
                edges[i].push(j);
                edges[j].push(i);
                gaps.insert((i, j), l);
            }
        }
    }
    let mut seen = HashSet::new();
    let mut consumed = HashSet::new();
    let mut out = vec![];
    for i in 0..boxes.len() {
        if seen.contains(&i) {
            continue;
        }
        let mut group = vec![];
        let mut stack = vec![i];
        while let Some(j) = stack.pop() {
            if seen.insert(j) {
                group.push(j);
                stack.extend(edges[j].iter().copied())
            }
        }
        if group.len() < 3 {
            continue;
        }
        group.sort_by(|&i, &j| boxes[i][0].total_cmp(&boxes[j][0]));
        let Some(members) = group
            .windows(2)
            .map(|p| gaps.get(&(p[0], p[1])).copied())
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let row = members[0].visual_row_id;
        if row.is_none() || members.iter().any(|l| l.visual_row_id != row) {
            continue;
        }
        let b = union(
            group
                .iter()
                .map(|&i| boxes[i])
                .chain(members.iter().map(|l| l.bbox)),
        )
        .unwrap();
        if excluded.iter().any(|&r| overlap(b, r, true) >= 0.5)
            || s.lines.iter().any(|l| {
                let center = geo::center(l.bbox);
                !taken.contains(&l.source_index)
                    && geo::contains(b, center)
                    && !members.iter().any(|m| m.source_index == l.source_index)
                    && !group.iter().any(|&i| geo::contains(boxes[i], center))
            })
        {
            continue;
        }
        out.push((b, row));
        consumed.extend(group)
    }
    out.extend(
        boxes
            .iter()
            .enumerate()
            .filter_map(|(i, &b)| (!consumed.contains(&i)).then_some((b, None))),
    );
    out.sort_by(|a, b| by_position(&a.0, &b.0));
    out
}
/// 按可见文字和重绘证据输出每个独立裁片，保留行内身份与卡片标签。
pub(crate) fn build(
    s: &Source,
    images: &[Box4],
    containers: &[Box4],
    taken: &Ids,
    confirmed: &[Box4],
) -> Result<Blocks> {
    let page = s.size[0].max(0.) * s.size[1].max(0.);
    if page <= 0. {
        return Ok(Default::default());
    }
    let mut signatures = vec![];
    let blocked = |b| containers.iter().any(|&r| overlap(b, r, true) >= 0.5);
    let clip = |&b| geo::clip(geo::normalize(Some(b), false), s.size);
    for b in s.snap.objects.signature_bboxes.iter().filter_map(clip) {
        if !blocked(b) && !signatures.iter().any(|&r| equal(b, r)) {
            signatures.push(b)
        }
    }
    let images = photos(s, images.iter().filter_map(clip).collect(), containers);
    let mut boxes = tiles(images, s.size);
    let em = s.median_height(f64::INFINITY);
    boxes.retain(|&b| {
        !background(s, b)
            && (area(b) / page >= MIN_AREA
                || side(b) >= 3. * em
                    && area(b) >= 0.0005 * s.size[0] * s.size[1]
                    && !s.lines.iter().any(|l| overlap(l.bbox, b, false) > 0.01))
            && !blocked(b)
            && !signatures.iter().any(|&r| equal(b, r))
    });
    let (boxes, labels) = composites::merge(s, boxes);
    let mut specs = vec![];
    for v in inline(s, &boxes, containers, taken) {
        if !specs.contains(&v) {
            specs.push(v)
        }
    }
    composites::remove(s, &mut specs);
    specs.extend(
        signatures
            .into_iter()
            .chain(confirmed.iter().copied())
            .map(|b| (b, None)),
    );
    specs.sort_by(|a, b| by_position(&a.0, &b.0));
    let mut members = vec![vec![]; specs.len()];
    let mut claimed = Ids::new();
    for l in s.lines.iter().filter(|l| !taken.contains(&l.source_index)) {
        if let Some((i, _)) = specs
            .iter()
            .enumerate()
            .filter(|(_, p)| geo::contains(p.0, geo::center(l.bbox)))
            .min_by(|a, b| area(a.1.0).total_cmp(&area(b.1.0)))
        {
            members[i].push(l);
            claimed.insert(l.source_index);
        }
    }
    let mut blocks = vec![];
    for ((b, id), items) in specs.into_iter().zip(members) {
        let mut v =
            json!({"type":"image","bbox":b,"angle":0,"content":content(&items,s.size,false)?});
        if let Some(i) = id {
            v["_inline_visual_row_id"] = i.into()
        }
        if !items.is_empty()
            && let Some((_, label)) = labels.iter().find(|p| p.0 == b)
        {
            v["_raster_card_label_bbox"] = json!(label)
        }
        lines::retain_members(&mut v, items.into_iter(), s.roles.diagnostics);
        blocks.push(v)
    }
    Ok((blocks, claimed))
}
