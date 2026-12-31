//! 注释与正文容器的方向、投影、间距和遮挡关系。只在组合框明显改善覆盖时采用多图父块。
use super::*;
/// 父对象两侧暂扩一个行高，用重叠的短边比例和注释覆盖率分别约束归属。
pub(super) fn metrics(a: Box4, b: Box4, axis: usize, h: f64) -> [f64; 3] {
    let (x, y) = (a[axis], a[axis + 2]);
    let (u, v) = (b[axis], b[axis + 2]);
    let overlap = (y.min(v + h) - x.max(u - h)).max(0.);
    let len = (y - x).max(0.1);
    [
        overlap / len.min((v + h - (u - h)).max(0.1)),
        overlap / len,
        ((x + y) / 2. - (u + v) / 2.).abs() / len.max(v - u),
    ]
}
/// 四向候选按中心方位、边缘穿入距离和容差后的正交投影判断。
pub(super) fn direction(
    parent: &Parent,
    k: usize,
    a: Box4,
    h: f64,
    dir: Direction,
    max: f64,
) -> Option<Relation> {
    let b = parent.b;
    let (signed, axis) = match dir {
        Above if cy(a) <= cy(b) => (b[1] - a[3], 0),
        Below if cy(a) >= cy(b) => (a[1] - b[3], 0),
        Left if cx(a) <= cx(b) => (b[0] - a[2], 1),
        Right if cx(a) >= cx(b) => (a[0] - b[2], 1),
        _ => return None,
    };
    let gap = signed.max(0.);
    if gap > max * h || -signed > h {
        return None;
    }
    let [projection, coverage, offset] = metrics(a, b, axis, h);
    let centered = axis == 0 && offset <= 0.08 && projection >= 0.95;
    let inset = axis == 0 && width(b) >= 1.5 * width(a) && gap <= 2. * h && coverage >= 0.5;
    if projection < (if inset { 0.5 } else { 0.8 }) || coverage < 0.65 && !centered {
        return None;
    }
    Some(Relation {
        parent: k,
        dir,
        gap: gap / h,
        projection,
        coverage,
        offset,
    })
}
/// 题名允许四个方向，脚注仅允许在父对象局部下方。
fn best(parent: &Parent, k: usize, b: Box4, h: f64, kind: Kind) -> Option<Relation> {
    if kind == Footnote {
        return direction(parent, k, b, h, Below, 6.);
    }
    [Above, Below, Left, Right]
        .iter()
        .filter_map(|&dir| direction(parent, k, b, h, dir, 4.))
        .min_by(|x, y| x.rank().partial_cmp(&y.rank()).unwrap())
}
/// 检查关联通道内的同向非注释块，不能越过紧邻的正文或装饰对象。
pub(super) fn intervening(
    parent: &Parent,
    r: Relation,
    a: Box4,
    h: f64,
    blocks: &[Assembled],
    size: Size,
    ignore: impl Fn(usize) -> bool,
) -> bool {
    if r.gap <= 0. {
        return false;
    }
    let b = parent.b;
    let axis = usize::from(matches!(r.dir, Left | Right));
    let lo = a[axis].max(b[axis]) - 0.25 * h;
    let hi = a[axis + 2].min(b[axis + 2]) + 0.25 * h;
    let corridor = match r.dir {
        Above => [lo, a[3], hi, b[1]],
        Below => [lo, b[3], hi, a[1]],
        Left => [a[2], lo, b[0], hi],
        Right => [b[2], lo, a[0], hi],
    };
    geo::nonempty(corridor)
        && blocks.iter().enumerate().any(|(i, p)| {
            !ignore(i)
                && !parent.ids.contains(&i)
                && p.direction() == parent.angle
                && local(p, size, parent.angle)
                    .is_some_and(|b| lines::merge::intersects(b, corridor))
        })
}
/// 没有普通候选时，唯一一张支持略向外伸出的强图题的图像可补为父图。
fn outdented(a: Box4, b: Box4, k: usize, h: f64) -> Option<Relation> {
    let (dir, gap) = if a[3] <= b[1] {
        (Above, b[1] - a[3])
    } else {
        (Below, a[1] - b[3])
    };
    let [projection, coverage, offset] = metrics(a, b, 0, h);
    ((0.0..=3. * h).contains(&gap)
        && projection >= 0.55
        && coverage >= 0.55
        && a[0] >= b[0] - 0.45 * width(b)
        && a[2] <= b[2] + 0.45 * width(b))
    .then_some(Relation {
        parent: k,
        dir,
        gap: gap / h,
        projection,
        coverage,
        offset,
    })
}
/// 比较单图、表、代码及组合容器的关联；有明确图形语义时优先上方题名对应的图。
pub(super) fn choose(
    i: usize,
    kind: Kind,
    blocks: &[Assembled],
    size: Size,
    parents: &[Parent],
    kinds: &Kinds,
) -> Option<Relation> {
    let v = &blocks[i];
    let angle = v.direction();
    let a = local(v, size, angle)?;
    let h = line_height(v, size);
    let same = parents.iter().enumerate().filter(|(_, p)| p.angle == angle);
    let mut relations = same
        .clone()
        .filter_map(|(k, p)| best(p, k, a, h, kind))
        .collect::<Vec<_>>();
    let images = same.filter(|(_, p)| p.ids.len() == 1 && blocks[p.ids[0]].kind() == "image");
    if kind == Caption && relations.is_empty() && strong(v.text()) {
        let mut alternatives = images.clone().filter_map(|(k, p)| outdented(a, p.b, k, h));
        if let Some(r) = alternatives.next()
            && alternatives.next().is_none()
        {
            relations.push(r)
        }
    }
    if kind == Footnote {
        for (k, p) in images {
            let b = p.b;
            if !(0.0..=6. * h).contains(&(a[1] - b[3]))
                || !(b[0] - 0.25 * width(b)..=b[2]).contains(&a[0])
                || a[2] > b[2] + 0.25 * width(b)
            {
                continue;
            }
            if kinds.keys().any(|&j| {
                let q = &blocks[j];
                q.direction() == angle
                    && strong(q.text())
                    && local(q, size, angle)
                        .and_then(|c| best(p, k, c, line_height(q, size), Caption))
                        .is_some()
            }) {
                relations.push(Relation::certain(k, Below, (a[1] - b[3]) / h));
            }
        }
    }
    let singles = relations
        .iter()
        .copied()
        .filter(|r| parents[r.parent].ids.len() == 1)
        .collect::<Vec<_>>();
    relations.retain(|&r| {
        let p = &parents[r.parent];
        if p.ids.len() > 1
            && singles.iter().any(|s| {
                s.dir == r.dir
                    && p.ids.contains(&parents[s.parent].ids[0])
                    && r.coverage < s.coverage + 0.15
            })
        {
            return false;
        }
        !intervening(p, r, a, h, blocks, size, |j| {
            j == i || kinds.contains_key(&j)
        })
    });
    if kind == Caption && chart(v) && relations.iter().any(|r| parents[r.parent].numeric) {
        let above = |r: &Relation| !parents[r.parent].numeric && r.dir == Above;
        if relations.iter().any(above) {
            relations.retain(above);
        }
    }
    let key = |r: &Relation| {
        let ids = &parents[r.parent].ids;
        (r.rank(), ids.len(), ids)
    };
    relations
        .into_iter()
        .min_by(|a, b| key(a).partial_cmp(&key(b)).unwrap())
}
