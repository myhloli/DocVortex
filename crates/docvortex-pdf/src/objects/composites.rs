//! 使用真实绘制顺序、裁剪和隔离像素确认投影、屏幕和卡片组合。
use super::{
    bitmap::{Pixels, within},
    *,
};
type Member<'a, 'p, 'd> = &'a PageNode<'p, 'd>;
/// 在源放置范围内裁出当前可见区域的 64 级透明度样本。
pub(super) fn isolated(n: Member<'_, '_, '_>, bbox: Box4, g: PageGeometry) -> Option<Pixels> {
    let [a, _, _, d, e, f] = n.matrix;
    let left = e.min(e + a) - g.bbox.0;
    let top = g.bbox.3 - f.max(f + d);
    if a == 0. || d == 0. {
        return None;
    }
    let [x, y, r, b] = std::array::from_fn(|i| {
        let v = if i % 2 == 0 {
            (bbox[i] - left) / a.abs()
        } else {
            (bbox[i] - top) / d.abs()
        };
        (v * 64.).round_ties_even().clamp(0., 64.) as usize
    });
    if r < x + 16 || b < y + 16 {
        return None;
    }
    Some(
        Pixels::alpha(&n.bitmap(true, 4_000_000)?)?
            .sample(64, false)
            .crop([x, y, r, b]),
    )
}
/// 估算彩色原图，只在元数据满足预算时解码。
fn intrinsic(n: Member<'_, '_, '_>) -> Option<Pixels> {
    if !within(n, 500_000) {
        return None;
    }
    Some(Pixels::rgb(&n.bitmap(false, 500_000)?, false).sample(24, false))
}
/// 返回中心二分之一的半开区间，右侧与下侧按负数整除收窄。
fn center(alpha: &Pixels) -> Pixels {
    alpha.crop([
        alpha.w / 4,
        alpha.h / 4,
        alpha.w - alpha.w.div_ceil(4),
        alpha.h - alpha.h.div_ceil(4),
    ])
}
/// 单通道满足阈值的样本比例。
fn fraction(p: &Pixels, predicate: impl Fn(u8) -> bool) -> f64 {
    p.data.iter().filter(|&&v| predicate(v)).count() as f64 / p.data.len() as f64
}
/// 屏幕前景条件要求中央不透明；掩膜主体还需同时存在透明背景和足量主体。
fn foreground(n: Member<'_, '_, '_>, bbox: Box4, g: PageGeometry, mask: bool) -> bool {
    if !within(n, 2_000_000) {
        return false;
    }
    let Some(p) = isolated(n, bbox, g) else {
        return false;
    };
    let middle = fraction(&center(&p), |v| v >= 245);
    if mask {
        middle >= 0.6 && fraction(&p, |v| v >= 245) >= 0.3 && fraction(&p, |v| v <= 8) >= 0.2
    } else {
        middle >= 0.95
    }
}
/// 只为近灰度、中心透明的框或有明显透明边的灰色投影生成组合证据。
fn classify(n: Member<'_, '_, '_>, bbox: Box4, g: PageGeometry) -> Option<Option<Box4>> {
    let pixels = intrinsic(n)?;
    let pct = |f: fn(&[u8]) -> bool| {
        pixels
            .data
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|&rgb| f(rgb))
            .count() as f64
            / 576.
    };
    if pct(|p| p.iter().max().unwrap() - p.iter().min().unwrap() > 24) > 0.05 {
        return None;
    }
    let alpha = isolated(n, bbox, g)?;
    let c = center(&alpha);
    if n.clip.is_some() {
        return (fraction(&c, |v| v > 8) <= 0.05 && fraction(&alpha, |v| v >= 64) >= 0.1)
            .then_some(None);
    }
    let shade = c.data.iter().map(|&v| v as f64).sum::<f64>() / c.data.len() as f64;
    if pct(|rgb| rgb.iter().any(|&v| v > 85)) > 0.05
        || !(45.0..=200.0).contains(&shade)
        || fraction(&c, |v| (v as f64 - shade).abs() > 20.) > 0.05
        || fraction(&alpha, |v| v <= 12) < 0.05
    {
        return None;
    }
    let bounds = frame::ink_bounds(&alpha)?;
    Some(Some(std::array::from_fn(|i| {
        let axis = i % 2;
        bbox[axis]
            + bounds[i] as f64 / [alpha.w, alpha.h][axis] as f64 * (bbox[axis + 2] - bbox[axis])
    })))
}
/// 只处理页内轴对齐的独立位图，排除整页背景和超大采样。
fn eligible(n: Member<'_, '_, '_>, b: Box4, g: PageGeometry) -> bool {
    let [a, x, y, d, e, f] = n.matrix;
    n.depth == 0
        && x.abs() + y.abs() <= 1e-6
        && a.abs().min(d.abs()) >= 16.
        && a.abs().max(d.abs()) <= 1600.
        && g.bbox.0 <= e.min(e + a)
        && e.max(e + a) <= g.bbox.2
        && g.bbox.1 <= f.min(f + d)
        && f.max(f + d) <= g.bbox.3
        && geo::area(b) < 0.6 * (g.bbox.2 - g.bbox.0) * (g.bbox.3 - g.bbox.1)
}
/// 候选内图四边应在外图范围内，边距不超过相应轴长的上限。
fn margin(a: Box4, b: Box4) -> bool {
    let gap = [b[0] - a[0], b[1] - a[1], a[2] - b[2], a[3] - b[3]];
    let (w, h) = (a[2] - a[0], a[3] - a[1]);
    vector::sum(gap.into_iter()) >= 1.
        && gap
            .iter()
            .zip([w, h, w, h])
            .all(|(&v, span)| v >= 0. && v <= 0.18 * span)
        && gap[0] + gap[2] <= 0.23 * w
        && gap[1] + gap[3] <= 0.23 * h
}
/// 平色卡片内部每个颜色通道的变化不能超出原始阈值。
fn uniform(n: Member<'_, '_, '_>) -> bool {
    let Some(p) = intrinsic(n) else { return false };
    (0..3).all(|i| {
        let ch = p.data.iter().skip(i).step_by(3);
        ch.clone().max().unwrap() - ch.min().unwrap() <= 16
    })
}
/// 边框裁图和带标签的屏幕识别共用同一开口判定。
pub fn read_frame_opening(n: Member<'_, '_, '_>, b: Box4, g: PageGeometry) -> Option<Box4> {
    let [a, x, y, d, _, f] = n.matrix;
    if g.rotation != 0
        || n.depth != 0
        || x.abs() + y.abs() > 1e-6
        || a.abs().min(d.abs()) < 16.
        || a.abs().max(d.abs()) > 1600.
        || !within(n, 2_000_000)
    {
        return None;
    }
    let alpha = isolated(n, b, g)?;
    frame::opening(
        &alpha,
        b,
        b[1] <= 0.1 && f.max(f + d) > g.bbox.3 + 0.1,
        b[3] >= g.bbox.3 - g.bbox.1 - 0.1 && f.min(f + d) < g.bbox.1 - 0.1,
    )
}
/// 背景扩展只适用于侧边全高的窄幅面板。
fn extension(a: Box4, b: Box4, [w, h]: Size) -> bool {
    let (pw, ph) = (a[2] - a[0], a[3] - a[1]);
    pw >= 0.25 * w
        && pw <= 0.58 * w
        && ph >= 0.88 * h
        && a[0].min(w - a[2]) <= 0.04 * w
        && (0.12 * ph..=0.35 * ph).contains(&(b[1] - a[1]))
        && (a[0] - b[0]).abs() <= 0.03 * pw
        && (a[2] - b[2]).abs() <= 0.03 * pw
        && (a[3] - b[3]).abs() <= 0.03 * ph
}
/// 相同位置可能多次绘制，只有唯一放置可以参与合并。
pub(super) fn box_key(b: Box4) -> [u64; 4] {
    b.map(|x| if x == 0. { 0 } else { x.to_bits() })
}
/// 相邻两层同时经过开口和主体核验后，才把裁片来源写回对应对象。
fn attach_crops(
    nodes: &[Member<'_, '_, '_>],
    infos: &mut [PdfImageInfo],
    g: PageGeometry,
    eligible: &[usize],
    unique: impl Fn(usize) -> bool,
) {
    let mut grouped = std::collections::HashSet::new();
    for info in infos
        .iter()
        .filter(|v| v.shadow_ink_bbox.is_none() && !v.composite_inner_bboxes.is_empty())
    {
        let mut seen = vec![box_key(info.bbox)];
        for &b in &info.composite_inner_bboxes {
            let k = box_key(b);
            for &old in &seen {
                grouped.insert((old, k));
                grouped.insert((k, old));
            }
            seen.push(k)
        }
    }
    for i in 0..infos.len() - 1 {
        let j = i + 1;
        let (a, b) = (infos[i].bbox, infos[j].bbox);
        if !unique(i)
            || !unique(j)
            || !infos[i].composite_inner_bboxes.is_empty()
            || !infos[j].composite_inner_bboxes.is_empty()
            || infos[i].raster_pair.is_some()
            || grouped.contains(&(box_key(a), box_key(b)))
        {
            continue;
        }
        let (low, high) = (nodes[i], nodes[j]);
        if eligible.binary_search(&i).is_ok()
            && eligible.binary_search(&j).is_ok()
            && geo::intersection(a, b) == a
            && geo::area(a) >= 0.3 * (b[2] - b[0]) * (b[3] - b[1])
            && geo::area(a) < geo::area(b)
        {
            if read_frame_opening(high, b, g).is_some_and(|v| frame::fits(v, a))
                && foreground(low, a, g, false)
            {
                infos[j].raster_pair = Some((a, b))
            }
        } else if extension(a, b, document::visual_size(g))
            && [low, high]
                .iter()
                .all(|n| n.depth == 0 && n.matrix[1].abs() + n.matrix[2].abs() <= 1e-6)
            && low.matrix[0].abs().min(low.matrix[3].abs()) > 0.
            && high.matrix[0].abs().max(high.matrix[3].abs()) <= 1600.
            && foreground(high, b, g, true)
            && backdrops::diffuse(low, g, a, b)
        {
            infos[i].raster_pair = Some((b, b))
        }
    }
}
/// 在最近四个后续候选中寻找可证实的组合，不用相邻几何猜测透明关系。
pub(super) fn attach(nodes: &[Member<'_, '_, '_>], infos: &mut [PdfImageInfo], g: PageGeometry) {
    if infos.len() < 2 || g.rotation != 0 {
        return;
    }
    let mut counts = HashMap::<_, usize>::new();
    let eligible: Vec<_> = nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| {
            *counts.entry(box_key(infos[i].bbox)).or_default() += 1;
            eligible(n, infos[i].bbox, g).then_some(i)
        })
        .collect();
    let unique: Vec<_> = infos
        .iter()
        .map(|v| counts[&box_key(v.bbox)] == 1)
        .collect();
    for (slot, &idx) in eligible.iter().enumerate() {
        if !unique[idx] {
            continue;
        }
        let b = infos[idx].bbox;
        let candidates: Vec<_> = eligible[slot + 1..]
            .iter()
            .take(4)
            .copied()
            .filter(|&i| margin(b, infos[i].bbox))
            .collect();
        if candidates.is_empty() || candidates.iter().any(|&i| !unique[i]) {
            continue;
        }
        let Some(ink) = classify(nodes[idx], b, g) else {
            continue;
        };
        if ink.is_some() {
            if candidates != [idx + 1] || !foreground(nodes[idx + 1], infos[idx + 1].bbox, g, false)
            {
                continue;
            }
        } else if !candidates
            .iter()
            .all(|&i| nodes[i].clip.is_some() && uniform(nodes[i]))
        {
            continue;
        }
        infos[idx].composite_inner_bboxes = candidates.iter().map(|&i| infos[i].bbox).collect();
        infos[idx].shadow_ink_bbox = ink;
    }
    attach_crops(nodes, infos, g, &eligible, |i| unique[i]);
}
