//! 光看绘制顺序不足以认定遮挡。使用独立 Alpha 和暂时关闭图层后的真实局部像素给出证明。
use super::*;
use bitmap::Pixels;
use composites::box_key;
const MAX_CROP_PIXELS: f64 = 1_300_000.;
type Member<'a, 'p, 'd> = &'a PageNode<'p, 'd>;
#[derive(Debug, Clone, Copy)]
pub(crate) struct Patch {
    pub full: [u32; 2],
    pub region: [u32; 4],
}
/// 不启用小页放大的常规渲染比例。
pub(crate) fn primary(size: Size) -> f64 {
    raw::clamp_render_scale_to_max_edge(
        DEFAULT_RENDER_SCALE,
        size[0].max(size[1]),
        DEFAULT_RENDER_MAX_EDGE,
    )
}
impl Patch {
    /// 页宽高和每个裁边独立向上取整，与 PDFium 的渲染画布偏移保持一致。
    pub fn from_crop(g: PageGeometry, scale: f64, crop: Box4) -> Option<Self> {
        if !scale.is_finite() || scale <= 0. || crop.iter().any(|x| !x.is_finite() || *x < 0.) {
            return None;
        }
        let full = [g.width, g.height].map(|v| (v * scale).ceil() as u32);
        let [x, b, r, y] = crop.map(|v| (v * scale).ceil() as u32);
        let w = full[0].checked_sub(x)?.checked_sub(r)?;
        let h = full[1].checked_sub(y)?.checked_sub(b)?;
        (w > 0 && h > 0).then_some(Self {
            full,
            region: [x, y, w, h],
        })
    }
    /// 为图层验证构造带边缘的裁片，超出像素预算时不得据此移除图像。
    pub fn around(g: PageGeometry, [w, h]: Size, b: Box4, scale: f64, margin: f64) -> Option<Self> {
        if ((b[2] - b[0] + 2. * margin) * scale).ceil()
            * ((b[3] - b[1] + 2. * margin) * scale).ceil()
            > MAX_CROP_PIXELS
        {
            return None;
        }
        let crop = [b[0], h - b[3], w - b[2], b[1]].map(|v| (v - margin).max(0.));
        Self::from_crop(g, scale, crop)
    }
    /// 将区域像素中心映射回源页坐标。
    pub fn point(&self, index: usize, size: Size) -> Size {
        let w = self.region[2] as usize;
        let offsets = [index % w, index / w];
        std::array::from_fn(|i| {
            (f64::from(self.region[i]) + offsets[i] as f64 + 0.5) * size[i] / self.full[i] as f64
        })
    }
    /// 在同一页面上渲染一个区域，复位失败须传播给上层，不可继续使用污染的图形状态。
    pub fn render(
        &self,
        page: &PdfPage<'_>,
        transparent: bool,
        hidden: &[Member<'_, '_, '_>],
    ) -> Result<Option<Vec<u8>>> {
        match page
            .inner
            .render_isolated(self.full, self.region, transparent, hidden)
        {
            Ok(rgb) => Ok(Some(rgb)),
            Err(e @ PdfError::Operation("Cannot restore PDF object activity")) => {
                Err(read_error(e))
            }
            Err(_) => Ok(None),
        }
    }
}
/// 只检查原始放置为正向轴对齐的顶层位图。
pub(crate) fn axis(n: Member<'_, '_, '_>) -> bool {
    let [a, b, c, d, _, _] = n.matrix;
    n.depth == 0 && a > 0. && d > 0. && b.abs().max(c.abs()) <= 1e-6
}
/// 覆盖层必须完整包围下层且并非完全重合。
pub(crate) fn covers(a: Box4, b: Box4) -> bool {
    let gap = [a[0] - b[0], a[1] - b[1], b[2] - a[2], b[3] - a[3]];
    gap.iter().all(|&v| v >= -0.05) && vector::sum(gap.into_iter()) > 0.5
}
/// 判断裁剪错位造成的大范围重绘，完整包含情形另行处理。
fn shifted(a: Box4, b: Box4) -> bool {
    let shared = geo::area(geo::intersection(a, b));
    let (x, y) = (geo::area(a), geo::area(b));
    shared >= 0.92 * x.max(y) && shared < x.min(y) - 0.5
}
/// 源像素和实际显示面积均有预算。只有启用且无透明图形状态的位图可以证明遮挡。
fn alpha(n: Member<'_, '_, '_>) -> Option<Pixels> {
    let [w, h] = n.pixel_size()?;
    if !(1..=4_000_000).contains(&(u64::from(w) * u64::from(h)))
        || n.matrix[0].ceil() * n.matrix[3].ceil() > 1_000_000.
        || !n.active()
        || n.has_transparency()
    {
        return None;
    }
    Pixels::alpha(&n.bitmap(true, 1_000_000)?)
}
/// 投影下层边界至上层的透明通道，整个相交区域都必须完全不透明。
fn opaque(p: &Pixels, n: Member<'_, '_, '_>, b: Box4, g: PageGeometry) -> bool {
    let [_, _, _, d, e, f] = n.matrix;
    let (x, y) = (e - g.bbox.0, g.bbox.3 - f - d);
    let l = (b[0] - x).floor() as usize;
    let t = (b[1] - y).floor() as usize;
    let r = p.w.min((b[2] - x).ceil() as usize);
    let end = p.h.min((b[3] - y).ceil() as usize);
    l < r && t < end && (t..end).all(|i| p.data[i * p.w + l..i * p.w + r].iter().all(|&v| v == 255))
}
/// 在常用分辨率和放大分辨率分别关闭下层，任何像素变化都不认定为完全遮挡。
fn unchanged(page: &PdfPage<'_>, low: Member<'_, '_, '_>, b: Box4) -> Result<bool> {
    if !low.active() {
        return Ok(false);
    }
    for scale in [primary(page.size()), 6.] {
        let Some(p) = Patch::around(page.geometry, page.size(), b, scale, 1.) else {
            return Ok(false);
        };
        let Some(before) = p.render(page, false, &[])? else {
            return Ok(false);
        };
        if p.render(page, false, &[low])?
            .is_none_or(|after| after != before)
        {
            return Ok(false);
        }
    }
    Ok(true)
}
/// 任意通道的实际绝对差超过 12 才计入新增或残存墨迹。
pub(crate) fn changed(x: &[u8], y: &[u8]) -> bool {
    x.iter().zip(y).any(|(&a, &b)| a.abs_diff(b) > 12)
}
/// 四次局部渲染分别求出下层潜在墨迹、上层真实贡献和下层仍可见的墨迹。
fn repainted(
    page: &PdfPage<'_>,
    low: Member<'_, '_, '_>,
    high: Member<'_, '_, '_>,
    b: Box4,
) -> Result<bool> {
    let Some(p) = Patch::around(page.geometry, page.size(), b, primary(page.size()), 1.) else {
        return Ok(false);
    };
    if [low, high]
        .iter()
        .any(|n| !n.active() || n.marked_content_id().is_none_or(|id| id >= 0))
    {
        return Ok(false);
    }
    let Some(paper) = p.render(page, false, &[])? else {
        return Ok(false);
    };
    let Some(upper) = p.render(page, false, &[low])? else {
        return Ok(false);
    };
    let Some(lower) = p.render(page, false, &[high])? else {
        return Ok(false);
    };
    let Some(blank) = p.render(page, false, &[high, low])? else {
        return Ok(false);
    };
    let (mut target, mut survived, mut latent) = (0, 0, 0);
    for i in (0..paper.len()).step_by(3) {
        let a = &paper[i..i + 3];
        let b = &lower[i..i + 3];
        let lost = changed(b, &blank[i..i + 3]);
        let kept = changed(a, &upper[i..i + 3]);
        latent += usize::from(lost);
        survived += usize::from(kept);
        target += usize::from(lost && !kept && changed(a, b));
    }
    Ok(target as f64 >= 0.08 * (paper.len() / 3) as f64 && survived as f64 <= 0.05 * latent as f64)
}
/// 每种证据每页最多尝试四次，只检查接下来的八层，跳过已经确认的卡片组合。
pub(super) fn attach(
    page: &PdfPage<'_>,
    nodes: &[Member<'_, '_, '_>],
    infos: &mut [PdfImageInfo],
) -> Result<()> {
    if page.rotation() != 0 || infos.len() < 2 {
        return Ok(());
    }
    let mut counts = HashMap::<_, usize>::new();
    let mut grouped = std::collections::HashSet::new();
    for info in infos.iter() {
        *counts.entry(box_key(info.bbox)).or_default() += 1;
        if info.shadow_ink_bbox.is_none() {
            let mut seen = vec![box_key(info.bbox)];
            for &inner in &info.composite_inner_bboxes {
                let key = box_key(inner);
                for &other in &seen {
                    grouped.insert((other, key));
                    grouped.insert((key, other));
                }
                seen.push(key);
            }
        }
    }
    let mut attempts = [0, 0];
    let mut cache = HashMap::new();
    for i in 0..infos.len() - 1 {
        let a = infos[i].bbox;
        if counts[&box_key(a)] != 1 || !axis(nodes[i]) {
            continue;
        }
        for j in i + 1..infos.len().min(i + 9) {
            let b = infos[j].bbox;
            if counts[&box_key(b)] != 1
                || !axis(nodes[j])
                || geo::area(a) / geo::area(b) < 0.55
                || grouped.contains(&(box_key(a), box_key(b)))
            {
                continue;
            }
            let contained = covers(a, b);
            if !contained && (!shifted(a, b) || nodes[i].clip.is_none() || nodes[j].clip.is_none())
            {
                continue;
            }
            let n = &mut attempts[contained as usize];
            if *n >= 4 {
                continue;
            }
            *n += 1;
            if !contained {
                if repainted(page, nodes[i], nodes[j], a)? {
                    infos[j].repainted_inner_bboxes.push(a)
                }
            } else if cache
                .entry(j)
                .or_insert_with(|| alpha(nodes[j]))
                .as_ref()
                .is_some_and(|p| opaque(p, nodes[j], a, page.geometry))
                && unchanged(page, nodes[i], a)?
            {
                infos[j].occluded_inner_bboxes.push(a)
            }
        }
    }
    Ok(())
}

/// 判定像素中心是否落在扩张或内缩后的半开区域中。
fn inside([x, y]: Size, b: Box4, p: f64) -> bool {
    x >= b[0] - p && x < b[2] + p && y >= b[1] - p && y < b[3] + p
}
/// 可见墨迹必须同时满足像素数和局部密度门槛。
fn ink((total, changed): (usize, usize)) -> bool {
    changed >= 16 && changed as f64 >= 0.01 * total as f64
}
impl PdfPage<'_> {
    /// 对布局候选反查唯一且顺序正确的两次放置。分别禁用图层核对外露、遮盖和跨出的区域。
    pub fn verify_raster_repaint(&self, base: Box4, overlay: Box4, vector: Box4) -> Result<bool> {
        if self.rotation() != 0 || base == overlay {
            return Ok(false);
        }
        let images = self.inner.image_nodes(MAX_DEPTH).map_err(read_error)?;
        let mut matched = [None, None];
        for (i, n) in images.iter().enumerate() {
            let Some(b) = image_region(n, self.geometry) else {
                continue;
            };
            let Some(slot) = [base, overlay].iter().position(|v| *v == b) else {
                continue;
            };
            if matched[slot].is_some() || !axis(n) || n.marked_content_id().is_none_or(|v| v >= 0) {
                return Ok(false);
            }
            matched[slot] = Some(i);
        }
        let [Some(low), Some(high)] = matched else {
            return Ok(false);
        };
        if low >= high {
            return Ok(false);
        }
        let g = self.geometry;
        let size = [g.width, g.height];
        let scale = primary(size);
        let fringe = 1. / scale;
        let frame = geo::union_pair(base, overlay);
        let Some(p) = Patch::around(g, size, geo::union_pair(frame, vector), scale, fringe) else {
            return Ok(false);
        };
        let Some(paper) = p.render(self, false, &[])? else {
            return Ok(false);
        };
        let Some(upper) = p.render(self, false, &[&images[low]])? else {
            return Ok(false);
        };
        let Some(lower) = p.render(self, false, &[&images[high]])? else {
            return Ok(false);
        };
        let (mut visible, mut covered, mut common) = ((0, 0), (0, 0), (0, 0));
        for (i, pixel) in paper.as_chunks::<3>().0.iter().enumerate() {
            let pt = p.point(i, size);
            let regional = inside(pt, vector, 0.);
            if regional && !inside(pt, frame, fringe) && *pixel != [255; 3] {
                return Ok(false);
            }
            let other = &upper[i * 3..i * 3 + 3];
            if inside(pt, base, -4. * fringe) && inside(pt, overlay, -4. * fringe) {
                if other != pixel {
                    return Ok(false);
                }
                let delta = usize::from(changed(pixel, &lower[i * 3..i * 3 + 3]));
                covered.0 += 1;
                covered.1 += delta;
                if regional {
                    common.0 += 1;
                    common.1 += delta
                }
            }
            if inside(pt, base, -fringe) && !inside(pt, overlay, fringe) {
                visible.0 += 1;
                visible.1 += usize::from(changed(pixel, other));
            }
        }
        Ok(ink(visible) && ink(covered) && ink(common))
    }
}

/// 带标签同级图像必须同时满足上层不透明和下层两次隐去无变化。
pub(crate) fn fully_obscured(
    page: &PdfPage<'_>,
    low: Member<'_, '_, '_>,
    high: Member<'_, '_, '_>,
    b: Box4,
) -> Result<bool> {
    if !axis(low) || !axis(high) || !alpha(high).is_some_and(|a| opaque(&a, high, b, page.geometry))
    {
        return Ok(false);
    }
    unchanged(page, low, b)
}
