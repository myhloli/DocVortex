//! 以连通线组、二维复杂路径和填充容器定位矢量图形。
use super::*;
/// 顶层孤立的复杂线段需有足够面积和笔画，紧贴页面角落的组件还需要多色证据。
pub(super) fn isolated(s: &Source) -> Vec<Box4> {
    let em = s.median_height(10.);
    let [w, h] = s.size;
    let area = w * h;
    let paths = s
        .snap
        .paths
        .iter()
        .filter(|p| {
            p.form_depth == 0
                && (p.fill_visible || p.stroke_visible)
                && p.rectangle_bboxes.is_empty()
                && p.segment_count >= 8
                && geo::area(p.bbox) > 0.
                && geo::area(p.bbox) <= 0.06 * area
        })
        .collect::<Vec<_>>();
    let groups =
        kernel::isolated_path_groups(&paths.iter().map(|p| p.bbox).collect::<Vec<_>>(), em);
    let mut out = vec![];
    for ids in groups {
        let b = union(ids.iter().map(|&i| paths[i].bbox)).unwrap();
        if !(0.0005..=0.06).contains(&(geo::area(b) / area))
            || side(b) < 2.5 * em
            || ids
                .iter()
                .map(|&i| i64::from(paths[i].segment_count))
                .sum::<i64>()
                < 30
            || !ids
                .iter()
                .any(|&i| paths[i].segment_count >= 20 && side(paths[i].bbox) >= 1.5 * em)
        {
            continue;
        }
        let edges = [
            b[0] <= 0.2 * em,
            b[1] <= 0.2 * em,
            b[2] >= w - 0.2 * em,
            b[3] >= h - 0.2 * em,
        ]
        .into_iter()
        .filter(|v| *v)
        .count();
        if edges >= 2
            && (ids.len() < 8
                || ids
                    .iter()
                    .filter(|&&i| paths[i].fill_visible)
                    .map(|&i| paths[i].fill_rgba)
                    .collect::<HashSet<_>>()
                    .len()
                    < 3)
            || s.lines.iter().any(|l| geo::overlap(l.bbox, b, false) > 0.1)
            || s.images.iter().any(|&v| geo::overlap(b, v, true) > 0.2)
        {
            continue;
        }
        out.push(b)
    }
    out
}
/// 具有两个足够长的维度且不是 Form 子路径的复杂轮廓。
fn complex(p: &PdfPathInfo, em: f64) -> bool {
    p.form_depth == 0 && p.segment_count >= 6 && side(p.bbox) >= 1.5 * em
}
/// 填充背景中必须容纳至少四条独立路径，其中至少一条具有明显二维形状。
pub(super) fn containers(s: &Source, em: f64) -> Vec<Box4> {
    let area = (s.size[0] * s.size[1]).max(0.1);
    let mut out = vec![];
    for p in &s.snap.paths {
        let b = p.bbox;
        if p.form_depth != 0
            || !p.fill_visible
            || !(0.005..=0.5).contains(&(geo::area(b) / area))
            || side(b) < 4. * em
        {
            continue;
        }
        let mut count = 0;
        let mut shape = false;
        for q in &s.snap.paths {
            if q.source_index != p.source_index
                && geo::overlap(q.bbox, b, false) >= 0.9
                && geo::area(q.bbox) < 0.95 * geo::area(b)
            {
                count += 1;
                shape |= complex(q, em);
            }
            if count >= 4 && shape {
                out.push(b);
                break;
            }
        }
    }
    out
}
/// 绘图区不得跨越过大的页面范围，且需要与复杂路径相交。
fn plot(s: &Source, b: Box4, complex: &[Box4]) -> Option<Box4> {
    if width(b) > 0.65 * s.size[0] || height(b) > 0.5 * s.size[1] {
        return None;
    }
    let inner = union(
        complex
            .iter()
            .copied()
            .filter(|&a| geo::overlap(a, b, true) >= 0.2),
    )?;
    Some(geo::union_pair(b, inner))
}
/// 对竖线中心建立有序索引，按横线两个端点取候选，最终保留原始绘制次序。
pub(super) fn axes(s: &Source, em: f64) -> Vec<Box4> {
    let thin = (0.5 * em).max(1.);
    let t = em.max(2.);
    let mut horizontal = vec![];
    let mut vertical = vec![];
    let mut shapes = vec![];
    for p in &s.snap.paths {
        if complex(p, em) {
            shapes.push(p.bbox)
        }
        if p.form_depth != 0 || !p.stroke_visible {
            continue;
        }
        if height(p.bbox) <= thin && width(p.bbox) >= 6. * em {
            horizontal.push(p.bbox)
        }
        if width(p.bbox) <= thin && height(p.bbox) >= 6. * em {
            vertical.push(p.bbox)
        }
    }
    if shapes.is_empty() {
        return vec![];
    }
    let mut order = (0..vertical.len())
        .map(|i| (cx(vertical[i]), i))
        .collect::<Vec<_>>();
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut out = vec![];
    for a in horizontal {
        let mut ids = vec![];
        for x in [a[0], a[2]] {
            let lo = order.partition_point(|(v, _)| *v < (x - t).next_down());
            let hi = order.partition_point(|(v, _)| *v <= (x + t).next_up());
            ids.extend(order[lo..hi].iter().map(|x| x.1));
        }
        ids.sort_unstable();
        ids.dedup();
        for i in ids {
            let b = vertical[i];
            let x = cx(b);
            let y = cy(a);
            if (x - a[0]).abs().min((x - a[2]).abs()) <= t
                && (y - b[1]).abs().min((y - b[3]).abs()) <= t
                && let Some(b) = plot(s, geo::union_pair(a, b), &shapes)
            {
                out.push(b)
            }
        }
    }
    out
}
/// 对相邻绘图线执行扫描线并查集，分组和成员均按首次绘制次序输出。
pub(crate) fn components(lines: &[PdfDrawingLine], t: f64) -> Vec<Vec<usize>> {
    connect(
        &lines.iter().map(|l| l.bbox).collect::<Vec<_>>(),
        t,
        |a, b| distance(a, b) <= t,
    )
}
/// 扫描每个横向可能相邻的框对，具体邻接判定由图形或公式层提供。
pub(crate) fn connect(
    boxes: &[Box4],
    t: f64,
    near: impl Fn(Box4, Box4) -> bool,
) -> Vec<Vec<usize>> {
    /// 路径压缩避免多次查询产生深递归。
    fn find(p: &mut [usize], mut i: usize) -> usize {
        while p[i] != i {
            p[i] = p[p[i]];
            i = p[i]
        }
        i
    }
    let mut parents = (0..boxes.len()).collect::<Vec<_>>();
    let mut order = parents.clone();
    order.sort_by(|&a, &b| boxes[a][0].total_cmp(&boxes[b][0]));
    for (k, &i) in order.iter().enumerate() {
        let a = boxes[i];
        for &j in &order[k + 1..] {
            let b = boxes[j];
            if b[0] > a[2] + t {
                break;
            }
            if near(a, b) {
                let x = find(&mut parents, i);
                let y = find(&mut parents, j);
                parents[y] = x
            }
        }
    }
    let mut groups = indexmap::IndexMap::<usize, Vec<usize>>::new();
    for i in 0..boxes.len() {
        groups.entry(find(&mut parents, i)).or_default().push(i);
    }
    groups.into_values().collect()
}
/// 同时有横竖边和复杂路径的线组才作为图形；纯表格边框留给表格阶段。
pub(super) fn drawings(s: &Source, em: f64) -> Vec<Box4> {
    let shapes = s
        .snap
        .paths
        .iter()
        .filter(|p| complex(p, em))
        .map(|p| p.bbox)
        .collect::<Vec<_>>();
    if shapes.is_empty() {
        return vec![];
    }
    let mut out = vec![];
    for ids in components(&s.drawings, (0.75 * em).max(2.)) {
        let h = ids
            .iter()
            .filter(|&&i| s.drawings[i].orientation == Orientation::Horizontal)
            .count();
        if h < 2 || ids.len() - h < 2 {
            continue;
        }
        let b = union(ids.iter().map(|&i| s.drawings[i].bbox)).unwrap();
        if width(b) >= 4. * em
            && height(b) >= 3. * em
            && let Some(v) = plot(s, b, &shapes)
        {
            out.push(v)
        }
    }
    out
}
/// 先排除高置信表格，在中文松框异常页面以复杂图元簇和图标行恢复示意图。
pub(super) fn diagrams(s: &Source, em: f64) -> Vec<Box4> {
    if !s.inflated() {
        return vec![];
    }
    let mut tables = regions::tiled(s, &[])
        .into_iter()
        .chain(regions::nested(&s.snap.paths, s.size, &[]))
        .map(|c| c.bbox)
        .collect::<Vec<_>>();
    tables.extend(regions::closed_regions(s));
    let [w, h] = s.size;
    let area = w * h;
    let paths = s
        .snap
        .paths
        .iter()
        .filter(|p| {
            let b = p.bbox;
            p.form_depth == 0
                && (p.fill_visible || p.stroke_visible)
                && b[1] >= 0.08 * h
                && b[3] <= 0.93 * h
                && geo::area(b) < 0.5 * area
                && !tables.iter().any(|&v| geo::overlap(b, v, false) >= 0.9)
                && !(p.segment_count == 13 && width(b).max(height(b)) <= 1.1 * em)
        })
        .collect::<Vec<_>>();
    let prose = |b: Box4| {
        s.lines
            .iter()
            .filter(|l| {
                l.text.chars().count() >= 25
                    && width(l.bbox) > 0.6 * width(b)
                    && geo::overlap(l.bbox, b, false) > 0.2
            })
            .take(2)
            .count()
            >= 2
    };
    let mut result = vec![];
    for ids in
        kernel::isolated_path_groups(&paths.iter().map(|p| p.bbox).collect::<Vec<_>>(), 2. * em)
    {
        if ids.len() < 3
            || ids
                .iter()
                .map(|&i| i64::from(paths[i].segment_count))
                .sum::<i64>()
                < 100
        {
            continue;
        }
        let mut b = union(ids.iter().map(|&i| paths[i].bbox)).unwrap();
        if side(b) < 2. * em || !(0.001..=0.55).contains(&(geo::area(b) / area)) || prose(b) {
            continue;
        }
        for _ in 0..2 {
            let photos = s.images.iter().copied().filter(|&v| {
                geo::area(v) < 0.15 * area
                    && v[1] >= 0.08 * h
                    && v[3] <= 0.93 * h
                    && distance(v, b) <= 3. * em
            });
            let nearby = paths
                .iter()
                .map(|p| p.bbox)
                .filter(|&a| distance(a, b) <= 1.5 * em);
            let new = photos.chain(nearby).fold(b, geo::union_pair);
            if prose(new) {
                break;
            }
            b = new
        }
        let mut full = b;
        result.retain(|&v| {
            if geo::overlap(b, v, true) >= 0.2 {
                full = geo::union_pair(full, v);
                false
            } else {
                true
            }
        });
        result.push(full);
    }
    let icons = result
        .iter()
        .copied()
        .filter(|&b| {
            (2. * em..=5. * em).contains(&width(b)) && (2. * em..=5. * em).contains(&height(b))
        })
        .collect::<Vec<_>>();
    for &anchor in &icons {
        let peers = icons
            .iter()
            .copied()
            .filter(|&v| (cy(v) - cy(anchor)).abs() <= em)
            .collect::<Vec<_>>();
        if peers.len() < 4 {
            continue;
        }
        let row = geo::union(&peers).unwrap();
        let strips = paths
            .iter()
            .filter(|p| {
                p.fill_visible
                    && !p.rectangle_bboxes.is_empty()
                    && p.fill_rgba
                        .is_some_and(|[r, g, b, _]| r.min(g).min(b) < 230)
                    && (0.0..=4. * em).contains(&(p.bbox[1] - row[3]))
                    && (0.5 * em..=2. * em).contains(&height(p.bbox))
                    && width(p.bbox) >= 2. * em
            })
            .map(|p| p.bbox);
        let Some(strip) = union(strips).filter(|&b| width(b) >= 0.8 * width(row)) else {
            continue;
        };
        let b = geo::union_pair(row, strip);
        let labels = s
            .lines
            .iter()
            .filter(|l| {
                l.text.chars().count() <= 25
                    && width(l.bbox) < 0.2 * width(b)
                    && (b[0]..=b[2]).contains(&cx(l.bbox))
                    && (row[1]..=b[3] + 20. * em).contains(&l.bbox[1])
            })
            .map(|l| l.bbox);
        result.retain(|v| !peers.contains(v));
        result.push(labels.fold(b, geo::union_pair));
        break;
    }
    result
}
