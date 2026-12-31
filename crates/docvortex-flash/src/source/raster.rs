//! 跨页指纹只对大图生效。先保留有图注或引线支持的内容，再排除背景与重复水印。
use super::*;
use docvortex_pdf::PdfImageInfo as Image;
use std::collections::BTreeSet;
pub(crate) type Captions = Vec<(Box4, (Box4, String))>;
#[derive(Default, Clone)]
pub(crate) struct Raster {
    pub discarded: BTreeSet<usize>,
    pub callouts: Vec<(Box4, Box4)>,
    pub captions: Captions,
    pub composites: Vec<Image>,
    pub fingerprints: Option<Vec<(Box4, String)>>,
    pub insets: Vec<Box4>,
}
/// 保留与页边横幅尺寸和位置相符的候选。
pub(crate) fn banner(b: Box4, [w, h]: Size) -> bool {
    w > 0.
        && h > 0.
        && b[2] - b[0] >= 0.45 * w
        && b[3] - b[1] <= 0.11 * h
        && (b[3] <= 0.135 * h || b[1] >= 0.865 * h)
}
/// 同一页面反复绘制只贡献一票。
fn repeated(sources: &[Source]) -> HashSet<String> {
    let mut ids = HashMap::<&str, HashSet<usize>>::new();
    for s in sources {
        for img in &s.snap.objects.image_infos {
            if let Some(key) = &img.fingerprint
                && large(img.bbox, s.size)
            {
                ids.entry(key).or_default().insert(s.page_index);
            }
        }
    }
    ids.into_iter()
        .filter(|(_, pages)| pages.len() >= 3)
        .map(|(k, _)| k.to_owned())
        .collect()
}
/// 尺寸合格且面积至少占页面百分之八。
fn large(b: Box4, [w, h]: Size) -> bool {
    w > 0. && h > 0. && geo::normalize(Some(b), true).is_some() && geo::area(b) / (w * h) >= 0.08
}
/// 正文不可压在候选图像上，邻接的水平文字需要足够覆盖图像宽度。
fn placed_em(s: &Source, b: Box4) -> Option<f64> {
    let mut ems = vec![];
    let mut gap = f64::INFINITY;
    for l in s.lines.iter().filter(|l| !l.blank()) {
        let a = l.ink();
        if geo::overlap(a, b, false) > 0.1 {
            return None;
        }
        if l.angle == 0 && l.effective_height > 0. {
            ems.push(l.effective_height);
            let d = (b[1] - a[3]).max(a[1] - b[3]);
            if d >= 0. && geo::axis_overlap(a, b, 0, false) >= 0.55 * (b[2] - b[0]) {
                gap = gap.min(d)
            }
        }
    }
    let em = median(ems);
    (gap <= 3. * em).then_some(em)
}
/// 水平引线允许通过一个短竖折线接到面板边缘。
fn reaches([x, y]: Size, p: Box4, verticals: &[Box4], t: f64, bend: f64) -> bool {
    geo::contains([p[0] - t, p[1] - t, p[2] + t, p[3] + t], [x, y])
        || verticals.iter().any(|&v| {
            let sx = geo::center(v)[0];
            (p[0]..=p[2]).contains(&sx)
                && (sx - x).abs() <= t
                && v[3] - v[1] <= bend
                && ((v[1] - y).abs() <= t && (v[3] - p[1]).abs() <= t
                    || (v[3] - y).abs() <= t && (v[1] - p[3]).abs() <= t)
        })
}
/// 结合框线、填充面板和引线还原图像范围，拒绝包含独立正文或其他图片的区域。
fn callout(s: &Source, img: &Image, em: f64) -> Option<Box4> {
    let b = img.bbox;
    let (w, h, t) = (b[2] - b[0], b[3] - b[1], 0.22 * em);
    let rules = |o| {
        s.drawings
            .iter()
            .filter(|l| l.orientation == o)
            .map(|l| l.bbox)
            .collect::<Vec<_>>()
    };
    let horizontal = rules(Orientation::Horizontal);
    let vertical = rules(Orientation::Vertical);
    let strokes = s
        .snap
        .paths
        .iter()
        .filter(|p| p.stroke_visible)
        .map(|p| p.bbox)
        .collect::<Vec<_>>();
    let frames = strokes
        .iter()
        .copied()
        .filter(|&a| {
            geo::overlap(a, b, false) >= 0.8
                && (0.4 * w..=1.15 * w).contains(&(a[2] - a[0]))
                && (0.035 * h..=0.45 * h).contains(&(a[3] - a[1]))
                && [a[1], a[3]].iter().all(|y| {
                    horizontal.iter().any(|&r| {
                        (geo::center(r)[1] - y).abs() <= t
                            && geo::axis_overlap(r, a, 0, false) >= 0.85 * (a[2] - a[0])
                    })
                })
        })
        .collect::<Vec<_>>();
    if frames.is_empty() {
        return None;
    }
    let mut owned = HashSet::new();
    let mut all = b;
    for p in s
        .snap
        .paths
        .iter()
        .filter(|p| p.fill_visible)
        .map(|p| p.bbox)
    {
        if !(2. * em..=0.45 * w).contains(&(p[2] - p[0]))
            || !(2. * em..=0.45 * h).contains(&(p[3] - p[1]))
            || p[1] < b[1] - em
            || p[3] > b[3] + em
        {
            continue;
        }
        let left = p[2] <= b[0] + t;
        if !left && p[0] < b[2] - t {
            continue;
        }
        let Some(matched) = strokes
            .iter()
            .copied()
            .filter(|a| a.iter().zip(p).all(|(x, y)| (x - y).abs() <= t))
            .reduce(geo::union_pair)
        else {
            continue;
        };
        let p = geo::union_pair(matched, p);
        let text = s
            .lines
            .iter()
            .filter(|l| l.angle == 0 && !l.blank() && geo::overlap(l.ink(), p, false) >= 0.95)
            .collect::<Vec<_>>();
        let (lo, hi) = text
            .iter()
            .map(|l| geo::center(l.bbox)[1])
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), y| {
                (lo.min(y), hi.max(y))
            });
        if text.len() < 2 || hi - lo < 0.75 * em {
            continue;
        }
        for &frame in &frames {
            let edge = frame[if left { 0 } else { 2 }];
            for &r in &horizontal {
                let (inner, outer) = if left { (r[2], r[0]) } else { (r[0], r[2]) };
                let y = geo::center(r)[1];
                if (0.7 * em..=0.55 * w).contains(&(r[2] - r[0]))
                    && (inner - edge).abs() <= t
                    && frame[1] + t < y
                    && y < frame[3] - t
                    && reaches([outer, y], p, &vertical, t, 0.25 * h)
                {
                    all = geo::union_pair(all, geo::union_pair(p, geo::union_pair(r, frame)));
                    owned.extend(text.iter().map(|l| l.source_index));
                }
            }
        }
    }
    if owned.is_empty()
        || s.lines.iter().any(|l| {
            !owned.contains(&l.source_index)
                && !l.blank()
                && geo::overlap(l.ink(), all, false) > 0.1
        })
        || s.snap.objects.image_infos.iter().any(|v| {
            !std::ptr::eq(v, img)
                && geo::area(v.bbox) >= 0.02 * geo::area(b)
                && geo::overlap(v.bbox, all, false) >= 0.1
        })
    {
        return None;
    }
    Some(all)
}
/// 强图注与候选必须一一对应，重叠的其他文字和图像会撤销认领。
fn captions(s: &Source, candidates: &[&Image]) -> Captions {
    let images = &s.snap.objects.image_infos;
    let mut rows = vec![];
    for l in s.lines.iter().filter(|l| l.angle == 0) {
        let text = l.text.trim_start_matches(ucd::is_space).to_lowercase();
        if !["fig", "图", "chart", "diagram", "scheme"]
            .iter()
            .any(|p| text.starts_with(p))
            || !annotations::strong(&l.text)
        {
            continue;
        }
        let a = l.bbox;
        let em = (a[3] - a[1]).max(1.);
        let mut near = images.iter().filter(|v| {
            (0.0..=2. * em).contains(&(a[1] - v.bbox[3]))
                && geo::axis_overlap(v.bbox, a, 0, true) >= 0.75
        });
        let Some(v) = near.next() else { continue };
        if near.next().is_some() || !candidates.contains(&v) {
            continue;
        }
        if s.lines
            .iter()
            .any(|m| !m.blank() && geo::overlap(m.ink(), v.bbox, false) > 0.1)
            || images
                .iter()
                .any(|w| !std::ptr::eq(w, v) && geo::overlap(w.bbox, v.bbox, false) > 0.1)
        {
            continue;
        }
        rows.push((v.bbox, (a, l.text.clone())));
    }
    unique(rows)
}
/// 剔除拥有多条候选图注的歧义图片。
fn unique(rows: Captions) -> Captions {
    let mut counts = HashMap::new();
    for (b, _) in &rows {
        *counts.entry(b.map(f64::to_bits)).or_insert(0) += 1
    }
    rows.into_iter()
        .filter(|(b, _)| counts[&b.map(f64::to_bits)] == 1)
        .collect()
}
struct Placed {
    page: usize,
    bbox: Box4,
    center: Size,
    callout: Option<Box4>,
}
impl Placed {
    /// 在各自页面归一化后计算中心偏移，兼容不同页面尺寸。
    fn distance(&self, o: &Self) -> f64 {
        (self.center[0] - o.center[0])
            .abs()
            .max((self.center[1] - o.center[1]).abs())
    }
}
/// 在页面间发生明显位置变化且存在外接说明的位图可作为插图保留。
fn placements(sources: &mut [Source], repeated: &HashSet<String>) -> Vec<Vec<(Box4, Box4)>> {
    let mut out = vec![vec![]; sources.len()];
    if repeated.is_empty() {
        return out;
    }
    let mut groups = HashMap::<&str, Vec<Placed>>::new();
    for (page, s) in sources.iter_mut().enumerate() {
        let [w, h] = s.size;
        let set = s
            .snap
            .objects
            .image_infos
            .iter()
            .filter(|img| {
                !img.smooth_background
                    && img
                        .fingerprint
                        .as_ref()
                        .is_some_and(|k| repeated.contains(k))
                    && geo::area(img.bbox) >= 0.08 * w * h
            })
            .collect::<Vec<_>>();
        if set.is_empty() {
            continue;
        }
        s.raster.captions = captions(s, &set);
        out[page].extend(s.raster.captions.iter().map(|&(b, _)| (b, b)));
        for img in set {
            if let Some(em) = placed_em(s, img.bbox) {
                let [x, y] = geo::center(img.bbox);
                groups
                    .entry(img.fingerprint.as_deref().unwrap())
                    .or_default()
                    .push(Placed {
                        page,
                        bbox: img.bbox,
                        center: [x / w, y / h],
                        callout: callout(s, img, em),
                    });
            }
        }
    }
    for group in groups
        .values()
        .filter(|g| g.iter().any(|p| p.callout.is_some()))
    {
        for p in group {
            if p.callout.is_none()
                && group
                    .iter()
                    .filter(|o| p.distance(o) <= 0.02)
                    .map(|o| o.page)
                    .collect::<HashSet<_>>()
                    .len()
                    >= 3
            {
                continue;
            }
            if group.iter().any(|o| {
                p.page != o.page
                    && p.distance(o) >= 0.07
                    && (p.callout.is_some() || o.callout.is_some())
            }) {
                let items = &mut out[p.page];
                let b = p.callout.unwrap_or(p.bbox);
                if let Some(entry) = items.iter_mut().find(|(k, _)| *k == p.bbox) {
                    entry.1 = b
                } else {
                    items.push((p.bbox, b))
                }
            }
        }
    }
    out
}
/// 独立图层中至少三个带正文的子面板和成列文字同时出现时，才能舍弃安静的背景带。
pub(crate) fn backdrop(s: &Source, v: &Image, placed: &[(Box4, Box4)]) -> bool {
    if !s.links.is_empty()
        || !v.quiet_band_backdrop
        || !v.composite_inner_bboxes.is_empty()
        || !s.snap.objects.signature_bboxes.is_empty()
        || !s.snap.trusted.is_empty()
        || placed.iter().any(|(b, _)| *b == v.bbox)
    {
        return false;
    }
    let lines = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && !l.blank())
        .map(Item::ink)
        .collect::<Vec<_>>();
    let panels = s
        .snap
        .objects
        .image_infos
        .iter()
        .filter(|w| {
            !w.composite_inner_bboxes.is_empty()
                && geo::overlap(w.bbox, v.bbox, false) >= 0.99
                && lines
                    .iter()
                    .any(|&a| geo::overlap(a, w.bbox, false) >= 0.95)
        })
        .map(|w| w.bbox)
        .collect::<Vec<_>>();
    if panels.len() < 3 {
        return false;
    }
    let [left, top, right, bottom] = geo::union(&panels).unwrap();
    let (mut l, mut r) = (0, 0);
    for a in lines {
        let y = geo::center(a)[1];
        if geo::overlap(a, v.bbox, false) < 0.95
            || a[2] - a[0] < 0.22 * s.size[0]
            || y <= top
            || y >= bottom
        {
            continue;
        }
        if a[2] < left {
            l += 1
        }
        if a[0] > right {
            r += 1
        }
    }
    l.max(r) >= 4
}
/// 未参与其他放置、无文字路径的顶层纯图片 Form，才允许随底图一起丢弃。
fn discarded(s: &Source, smooth: &HashSet<usize>, repeat: &HashSet<usize>) -> BTreeSet<usize> {
    let o = &s.snap.objects;
    let mut placements = HashMap::new();
    let mut boxes = HashMap::new();
    for k in o.image_infos.iter().filter_map(|v| v.form_raster_id) {
        *placements.entry(k).or_insert(0) += 1
    }
    let roots = o
        .form_infos
        .iter()
        .filter(|f| f.parent_id.is_none())
        .collect::<Vec<_>>();
    for f in &roots {
        *boxes.entry(f.bbox.map(f64::to_bits)).or_insert(0) += 1
    }
    let mut out = BTreeSet::new();
    for f in roots {
        if !f.structure_valid
            || !f.text_indices.is_empty()
            || !f.path_indices.is_empty()
            || f.has_untracked_content
            || boxes[&f.bbox.map(f64::to_bits)] != 1
            || geo::area(f.bbox) < 0.8 * (s.size[0] * s.size[1])
        {
            continue;
        }
        let owned = f
            .image_source_ids
            .iter()
            .flatten()
            .copied()
            .collect::<HashSet<_>>();
        if owned.is_empty()
            || owned.len() != f.image_source_ids.len()
            || owned.iter().any(|k| {
                !(smooth.contains(k) || repeat.contains(k)) || placements.get(k) != Some(&1)
            })
        {
            continue;
        }
        if f.declared_watermark || !owned.is_disjoint(smooth) && !owned.is_disjoint(repeat) {
            out.insert(f.instance_id);
        }
    }
    out
}
/// 只在已证实空白的上边缘承载粗体展示标题时缩小图片框。
pub(crate) fn trim_top(lines: &[Item], images: &[&Image], boxes: &mut [Box4]) {
    let em = median(
        lines
            .iter()
            .filter(|l| l.angle == 0 && l.effective_height > 0.)
            .map(|l| l.effective_height)
            .collect(),
    );
    if em == 0. {
        return;
    }
    for b in boxes {
        if let Some(trim) = images
            .iter()
            .rev()
            .find(|v| v.bbox == *b)
            .and_then(|v| v.blank_top_bbox)
            && lines.iter().any(|l| {
                l.angle == 0
                    && l.effective_height >= 1.4 * em
                    && l.dominant_font_weight.unwrap_or(400.) >= 600.
                    && geo::axis_overlap(l.bbox, *b, 0, true) >= 0.5
                    && l.bbox[1] < trim[1]
                    && b[1] + 0.1 * em < l.bbox[3]
                    && l.bbox[3] <= trim[1]
            })
        {
            *b = trim;
        }
    }
}
/// 先识别图像实例的独立内容，再筛除水印，在最终坐标上记录复合图与内嵌底图证据。
pub(crate) fn collect(sources: &mut [Source], layout: bool) {
    let repeated = repeated(sources);
    let all = placements(sources, &repeated);
    let banners = layout && sources.len() >= 3;
    for (s, placed) in sources.iter_mut().zip(all) {
        let mut images = s
            .snap
            .objects
            .image_infos
            .iter()
            .filter(|v| !backdrop(s, v, &placed))
            .collect::<Vec<_>>();
        s.raster
            .captions
            .retain(|(b, _)| placed.contains(&(*b, *b)));
        let text = s.lines.len() >= 3
            && s.lines
                .iter()
                .map(|l| l.text.trim_matches(ucd::is_space).chars().count())
                .sum::<usize>()
                >= 60;
        let forms = text && !s.snap.objects.form_infos.is_empty();
        let mut smooth = HashSet::new();
        let mut repeat = HashSet::new();
        if text {
            images.retain(|v| {
                if v.smooth_background
                    && forms
                    && let Some(id) = v.form_raster_id
                {
                    smooth.insert(id);
                }
                !v.smooth_background
            });
        }
        if banners {
            let mut list = vec![];
            for v in &images {
                if let Some(key) = v.fingerprint.as_ref().filter(|k| !k.is_empty())
                    && banner(v.bbox, s.size)
                {
                    if let Some((_, value)) = list.iter_mut().find(|(b, _)| *b == v.bbox) {
                        *value = key.clone()
                    } else {
                        list.push((v.bbox, key.clone()))
                    }
                }
            }
            s.raster.fingerprints = Some(list);
        }
        for v in &images {
            let confirmed = placed.iter().any(|(b, _)| *b == v.bbox)
                && !s.raster.captions.iter().any(|(b, _)| *b == v.bbox);
            if !confirmed
                && v.fingerprint.as_ref().is_some_and(|k| repeated.contains(k))
                && large(v.bbox, s.size)
            {
                if forms && let Some(id) = v.form_raster_id {
                    repeat.insert(id);
                }
            } else {
                s.images.push(v.bbox)
            }
        }
        if !smooth.is_empty() || !repeat.is_empty() {
            s.raster.discarded = discarded(s, &smooth, &repeat)
        }
        s.raster.callouts = placed.into_iter().filter(|(a, b)| a != b).collect();
        for b in &mut s.images {
            if let Some((_, x)) = s.raster.callouts.iter().find(|(k, _)| k == b) {
                *b = *x
            }
        }
        trim_top(&s.lines, &images, &mut s.images);
        if s.images.len() >= 2 {
            s.raster.insets = images
                .iter()
                .filter(|v| {
                    v.fingerprint.as_ref().is_some_and(|k| !k.is_empty())
                        && !v.smooth_background
                        && !v.quiet_band_backdrop
                        && geo::area(v.bbox) >= 0.5 * s.size[0] * s.size[1]
                })
                .map(|v| v.bbox)
                .collect();
            s.raster
                .insets
                .sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            s.raster.insets.dedup();
        }
        s.raster.composites = images
            .into_iter()
            .filter(|v| {
                !v.composite_inner_bboxes.is_empty()
                    || v.raster_pair.is_some()
                    || !v.occluded_inner_bboxes.is_empty()
                    || !v.repainted_inner_bboxes.is_empty()
            })
            .cloned()
            .collect();
    }
}
