//! 阴影、卡片和局部覆盖图层按原始绘制证据裁剪，避免把外部文字并入照片。
use super::*;
type Replacements = Vec<(Box4, Box4)>;
/// 从每个外部印刷元素选择损失最小且不切入主体的一边，至少保留原始阴影的可见墨迹比例。
fn crop_shadow(
    outer: Box4,
    inner: Box4,
    ink: Box4,
    foreign: &[Box4],
    paths: &[PdfPathInfo],
) -> Option<Box4> {
    let mut crop = outer;
    for &line in foreign {
        let r = paths
            .iter()
            .rev()
            .filter(|p| {
                p.fill_visible
                    && p.fill_rgba.is_some_and(|c| c[3] >= 192)
                    && area(p.bbox) <= (8. * area(line)).min(0.18 * area(outer))
                    && overlap(line, p.bbox, false) >= 0.9
                    && overlap(p.bbox, inner, false) <= 0.01
            })
            .map(|p| p.bbox)
            .max_by(|a, b| area(*a).total_cmp(&area(*b)))
            .unwrap_or(line);
        if overlap(r, outer, false) <= 0. {
            continue;
        }
        let (_, i, v) = (0..4)
            .filter_map(|i| {
                let sign = if i < 2 { 1. } else { -1. };
                let point = r[(i + 2) % 4];
                let loss = sign * (point - crop[i]);
                (loss >= 0. && sign * (point - inner[i]) <= 0.).then_some((loss, i, point))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))?;
        crop[i] = v;
    }
    (overlap(ink, crop, false) >= 0.96).then_some(crop)
}
/// 从最后一次有效替代记录读取目标框。
fn resolve(b: Box4, replacements: &Replacements) -> Box4 {
    replacements
        .iter()
        .rev()
        .find(|p| p.0 == b)
        .map_or(b, |p| p.1)
}
/// 合并已经通过底层取证的层，保留可用于后续题名检查的卡片文字范围。
pub(super) fn merge(s: &Source, boxes: Vec<Box4>) -> (Vec<Box4>, Replacements) {
    let mut labels = vec![];
    if s.raster.composites.is_empty() {
        return (boxes, labels);
    }
    let mut replacements: Replacements = vec![];
    let mut used = vec![];
    let lines = s
        .lines
        .iter()
        .filter(|l| !l.blank())
        .map(Item::ink)
        .collect::<Vec<_>>();
    for info in &s.raster.composites {
        let b = info.bbox;
        if !boxes.contains(&b) || used.contains(&b) {
            continue;
        }
        if let Some((inner, crop)) = info.raster_pair {
            if crop == b
                && boxes.contains(&inner)
                && !used.contains(&inner)
                && !replacements.iter().any(|r| r.0 == inner)
                && !lines
                    .iter()
                    .any(|&l| overlap(l, crop, false) >= 0.05 && overlap(l, inner, false) < 0.6)
            {
                replacements.push((b, crop));
                used.push(inner)
            }
            continue;
        }
        let members = info
            .composite_inner_bboxes
            .iter()
            .copied()
            .filter(|r| boxes.contains(r) && !used.contains(r))
            .collect::<Vec<_>>();
        let (inside, vicinity) = if info.shadow_ink_bbox.is_some() {
            if members.is_empty() {
                continue;
            }
            (&members, expand(b, 0.05 * side(b)))
        } else {
            (&info.composite_inner_bboxes, b)
        };
        let foreign = lines
            .iter()
            .copied()
            .filter(|&l| {
                overlap(l, vicinity, false) >= 0.05
                    && !inside.iter().any(|&r| overlap(l, r, false) >= 0.6)
            })
            .collect::<Vec<_>>();
        let mut crop = b;
        if let Some(ink) = info.shadow_ink_bbox {
            if !foreign.is_empty() {
                let Some(r) = crop_shadow(b, members[0], ink, &foreign, &s.snap.paths) else {
                    continue;
                };
                crop = r;
            }
        } else {
            if !foreign.is_empty() {
                continue;
            }
            let Some(r) = union(
                lines
                    .iter()
                    .copied()
                    .filter(|&l| inside.iter().any(|&r| overlap(l, r, false) >= 0.9)),
            ) else {
                continue;
            };
            labels.push((b, r))
        }
        replacements.push((b, crop));
        used.extend(members)
    }
    (
        boxes
            .into_iter()
            .filter(|r| !used.contains(r))
            .map(|b| resolve(b, &replacements))
            .collect(),
        labels,
    )
}
/// 大图先判定是否遮挡小图；区域内有独立文字时保留小图。
pub(crate) fn occluded(s: &Source, plain: &[Box4]) -> Vec<Box4> {
    let mut removed = vec![];
    let mut infos = s.raster.composites.iter().collect::<Vec<_>>();
    infos.sort_by(|a, b| area(b.bbox).total_cmp(&area(a.bbox)));
    for info in infos {
        if !plain.contains(&info.bbox) || removed.contains(&info.bbox) {
            continue;
        }
        for &r in &info.occluded_inner_bboxes {
            if plain.contains(&r)
                && !s
                    .lines
                    .iter()
                    .any(|l| !l.blank() && overlap(l.ink(), r, false) > 0.)
            {
                removed.push(r)
            }
        }
    }
    removed
}
/// 同一个图层同时出现在多个重绘对时不做替换，行内图片独立保留。
pub(super) fn remove(s: &Source, specs: &mut Vec<Spec>) {
    if s.raster.composites.is_empty() {
        return;
    }
    let mut plain = specs
        .iter()
        .filter_map(|(b, row)| row.is_none().then_some(*b))
        .collect::<Vec<_>>();
    let mut removed = occluded(s, &plain);
    plain.retain(|b| !removed.contains(b) && !specs.iter().any(|v| v.0 == *b && v.1.is_some()));
    let pairs = s
        .raster
        .composites
        .iter()
        .filter(|info| plain.contains(&info.bbox))
        .flat_map(|info| {
            info.repainted_inner_bboxes
                .iter()
                .map(move |&r| [r, info.bbox])
        })
        .filter(|pair| plain.contains(&pair[0]))
        .collect::<Vec<_>>();
    let mut replacements = vec![];
    for &[inner, outer] in &pairs {
        if [inner, outer]
            .iter()
            .any(|r| pairs.iter().flatten().filter(|v| *v == r).count() != 1)
        {
            continue;
        }
        let b = geo::union_pair(inner, outer);
        if s.lines
            .iter()
            .any(|l| !l.blank() && overlap(l.ink(), b, false) > 0.)
        {
            continue;
        }
        replacements.push((outer, b));
        removed.push(inner)
    }
    specs.retain_mut(|(b, row)| {
        if row.is_some() {
            return true;
        }
        if removed.contains(b) {
            return false;
        }
        *b = resolve(*b, &replacements);
        true
    })
}
