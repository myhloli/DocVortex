//! 单图与多图组合保留各自父框，成对的表格面板还需独立的分图标记证据。
use super::*;
/// 靠近且在正交方向重叠过半的两个图像可拥有共同注释。
fn adjacent(a: Box4, b: Box4, h: f64) -> bool {
    a[0].max(b[0]) - a[2].min(b[2]) <= 2. * h && overlap(a, b) >= 0.5
        || vertical(a, b) <= 2. * h
            && geo::axis_overlap(a, b, 0, false) / width(a).min(width(b)).max(0.1) >= 0.5
}
/// 在同一旋转方向中寻找多图连通分量，单个图、表和代码容器继续保留。
pub(super) fn collect(blocks: &[Assembled], size: Size, h: f64) -> Vec<Parent> {
    let mut parents = vec![];
    let mut images = IndexMap::<i32, BTreeSet<usize>>::new();
    let mut boxes = HashMap::new();
    for (i, v) in blocks.iter().enumerate() {
        if !matches!(v.kind(), "image" | "table" | "code") {
            continue;
        }
        let angle = v.direction();
        let Some(b) = local(v, size, angle) else {
            continue;
        };
        parents.push(Parent {
            ids: vec![i],
            angle,
            b,
            numeric: v.flag("_native_numeric_grid"),
        });
        if v.kind() == "image" {
            images.entry(angle).or_default().insert(i);
            boxes.insert(i, b);
        }
    }
    for (angle, mut pending) in images {
        while let Some(i) = pending.pop_first() {
            let mut ids = vec![i];
            let mut n = 0;
            while n < ids.len() {
                let b = boxes[&ids[n]];
                pending.retain(|j| {
                    if adjacent(b, boxes[j], h) {
                        ids.push(*j);
                        false
                    } else {
                        true
                    }
                });
                n += 1;
            }
            if ids.len() < 2 {
                continue;
            }
            ids.sort_unstable();
            let b = union(ids.iter().map(|i| boxes[i])).unwrap();
            parents.push(Parent {
                ids,
                angle,
                b,
                numeric: false,
            });
        }
    }
    parents
}
/// 每个面板应有唯一一个与之同宽域、位于总表题上方的子标题。
fn note(
    p: &Parent,
    blocks: &[Assembled],
    size: Size,
    caption: Box4,
    h: f64,
    pattern: &Regex,
) -> Option<usize> {
    let b = p.b;
    let mut matches = blocks.iter().enumerate().filter_map(|(i, v)| {
        if v.kind() != "text" || v.direction() != p.angle || !pattern.is_match(v.text()) {
            return None;
        }
        let a = local(v, size, p.angle)?;
        ((0.0..=2. * h).contains(&(a[1] - b[3]))
            && a[3] <= caption[1] + 0.1 * h
            && a[0] >= b[0] - 0.25 * h
            && a[2] <= b[2] + 0.25 * h
            && (0.75 * h..=1.25 * h).contains(&line_height(v, size)))
        .then_some(i)
    });
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}
/// 两张平行表、顺次的子标题和无遮挡的共同表题才能组成联合父块。
pub(super) fn panels(
    blocks: &[Assembled],
    size: Size,
    parents: &mut Vec<Parent>,
    kinds: &mut Kinds,
) {
    let tables = parents
        .iter()
        .enumerate()
        .filter_map(|(i, p)| (p.ids.len() == 1 && blocks[p.ids[0]].kind() == "table").then_some(i))
        .collect::<Vec<_>>();
    if tables.len() < 2 {
        return;
    }
    for (i, k) in kinds.clone() {
        let v = &blocks[i];
        if k != Caption || !re!(r"(?i)^\s*tab(?:le)?[.\s0-9]").is_match(v.text()) {
            continue;
        }
        let angle = v.direction();
        let h = line_height(v, size);
        let Some(c) = local(v, size, angle) else {
            continue;
        };
        let mut nearby = tables
            .iter()
            .map(|&j| &parents[j])
            .filter(|p| {
                p.angle == angle
                    && (0.0..=4. * h).contains(&(c[1] - p.b[3]))
                    && p.b[0] >= c[0] - h
                    && p.b[2] <= c[2] + h
            })
            .collect::<Vec<_>>();
        nearby.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
        let [l, r] = nearby[..] else { continue };
        let (a, b) = (l.b, r.b);
        if (a[1] - b[1]).abs() > 0.5 * h
            || (a[3] - b[3]).abs() > 0.5 * h
            || !(0.0..=8. * h).contains(&(b[0] - a[2]))
            || !(0.7..=1.43).contains(&(width(a) / width(b).max(1e-6)))
        {
            continue;
        }
        let Some(x) = note(l, blocks, size, c, h, re!(r"^\s*\(a\)\s+\S")) else {
            continue;
        };
        let Some(y) = note(r, blocks, size, c, h, re!(r"^\s*\(b\)\s+\S")) else {
            continue;
        };
        let parent = Parent {
            ids: vec![l.ids[0], r.ids[0]],
            angle,
            b: geo::union_pair(a, b),
            numeric: false,
        };
        let Some(relation) = relations::direction(&parent, parents.len(), c, h, Below, 4.) else {
            continue;
        };
        if relations::intervening(&parent, relation, c, h, blocks, size, |j| {
            kinds.contains_key(&j) || j == x || j == y
        }) {
            continue;
        }
        parents.push(parent);
        kinds.insert(x, Caption);
        kinds.insert(y, Caption);
    }
}
