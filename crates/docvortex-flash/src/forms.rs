//! 判断 Form XObject 是整页包装、装饰背景还是内容图。所有归属按实际调用身份裁定。
use super::*;
use docvortex_pdf::PdfFormInfo as Form;
use std::collections::BTreeSet;
/// 可见文字每一个合成字符都要至少有一个原始编号属于该 Form。
pub(crate) fn owns(l: &Item, members: &BTreeSet<usize>) -> bool {
    let mut any = false;
    for c in &l.chars {
        if c.text.chars().all(ucd::is_space) {
            continue;
        }
        any = true;
        if !char_ids(c).iter().any(|n| members.contains(n)) {
            return false;
        }
    }
    any
}
/// 有同尺寸相邻面板时以实际填充框为准，避免将其内的标签单独解释为正文。
pub(crate) fn panel(s: &Source, f: &Form) -> Option<Box4> {
    if f.path_indices.is_empty() {
        return None;
    }
    let boxes = |inside| {
        s.snap
            .paths
            .iter()
            .filter(move |p| p.fill_visible && f.path_indices.contains(&p.source_index) == inside)
            .flat_map(|p| p.rectangle_bboxes.iter().copied())
    };
    let area = geo::area(f.bbox);
    for b in boxes(true)
        .filter(|&b| geo::area(b) >= 0.7 * area && geo::overlap(b, f.bbox, false) >= 0.95)
    {
        let [x, y, r, bt] = b;
        let (w, h) = (r - x, bt - y);
        let tol = 0.03 * w.min(h);
        for [l, t, right, bottom] in boxes(false) {
            if (right - l - w).abs() > tol || (bottom - t - h).abs() > tol {
                continue;
            }
            if (t - y).abs() <= tol && (-tol..=0.35 * w).contains(&(l - r).max(x - right))
                || (l - x).abs() <= tol && (-tol..=0.35 * h).contains(&(t - bt).max(y - bottom))
            {
                return Some(b);
            }
        }
    }
    None
}
/// 匹配裁剪后的页面或原始媒体框，结构不可信的 Form 不参与自动展开。
fn page(s: &Source, f: &Form) -> bool {
    let [w, h] = s.size;
    f.structure_valid
        && f.declared_bbox.is_some_and(|b| {
            [[0., 0., w, h], f.media_bbox]
                .iter()
                .any(|v| (0..4).all(|i| (b[i] - v[i]).abs() <= 0.02 * s.size[i % 2]))
        })
}
/// 把整页外壳的层数扣除，保留内部嵌套路径的相对深度。
fn relative(s: &Source, f: &Form) -> Vec<PdfPathInfo> {
    s.snap
        .paths
        .iter()
        .filter(|p| f.path_indices.contains(&p.source_index))
        .cloned()
        .map(|mut p| {
            p.form_depth = p.form_depth.saturating_sub(f.occurrence.len());
            p
        })
        .collect()
}
/// 局部图形只借用本页文字、图像及认领证据，暂时切换到 Form 内的路径和扩大一倍的探测范围。
fn masks(s: &mut Source, f: &Form) -> Vec<Box4> {
    let mut out = f.image_bboxes.clone();
    out.extend(
        s.snap
            .objects
            .form_infos
            .iter()
            .filter(|c| {
                c.parent_id == Some(f.instance_id)
                    && !page(s, c)
                    && geo::area(c.bbox) >= 0.01 * s.size[0] * s.size[1]
            })
            .map(|c| c.bbox),
    );
    let em = scale(s);
    let mut items = relative(s, f);
    let diagonal = |p: &PdfPathInfo, scale: f64| {
        p.segment_count == 2
            && p.stroke_visible
            && (p.bbox[2] - p.bbox[0]).min(p.bbox[3] - p.bbox[1]) >= scale * em
    };
    let connectors = items
        .iter()
        .filter(|p| diagonal(p, 0.5))
        .collect::<Vec<_>>();
    for p in &items {
        if matches!(p.segment_count, 4 | 5)
            && connectors
                .iter()
                .any(|v| geo::overlap(v.bbox, p.bbox, false) >= 0.9)
            && items
                .iter()
                .filter(|q| {
                    q.source_index != p.source_index && geo::overlap(q.bbox, p.bbox, false) >= 0.9
                })
                .take(4)
                .count()
                >= 4
        {
            out.push(p.bbox)
        }
    }
    for p in &mut items {
        if diagonal(p, 1.5) {
            p.segment_count = 6
        }
    }
    let prev = std::mem::replace(&mut s.snap.paths, items);
    let size = s.size;
    s.size = size.map(|v| 2. * v);
    out.extend(graphics::strong(s));
    s.size = size;
    s.snap.paths = prev;
    out
}
/// 扫描所有相交矩形的横向切片，累计掩码并集，避免面板相互重叠部分被多次计数。
fn masked(b: Box4, masks: &[Box4]) -> bool {
    let rects = masks
        .iter()
        .map(|&v| geo::intersection(b, v))
        .filter(|v| geo::nonempty(*v))
        .collect::<Vec<_>>();
    let mut edges = rects.iter().flat_map(|r| [r[0], r[2]]).collect::<Vec<_>>();
    edges.sort_by(f64::total_cmp);
    edges.dedup();
    let mut area = 0.;
    for &[x, r] in edges.array_windows::<2>() {
        let mut spans = rects
            .iter()
            .filter(|v| v[0] <= x && v[2] >= r)
            .map(|v| [v[1], v[3]])
            .collect::<Vec<_>>();
        spans.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let (mut top, mut end, mut covered) = (0., 0., 0.);
        for [a, b] in spans {
            if a > end {
                covered += end - top;
                top = a;
                end = b
            } else {
                end = end.max(b)
            }
        }
        area += (r - x) * (covered + end - top)
    }
    area >= 0.8 * geo::area(b).max(0.1)
}
/// 从同角度墨迹推断稳定栏，每栏只接收与当前画面同源且没有被遮挡的文字。
fn lanes<'a>(
    items: &'a [Item],
    s: &Source,
    f: &Form,
    masks: &[Box4],
    body_only: bool,
) -> Vec<(i32, f64, lines::lanes::Lane<'a>)> {
    let mut groups = BTreeMap::<i32, Vec<&Item>>::new();
    for l in items {
        if body_only && (l.semantic_type.is_some() || annotations::strong(&l.text))
            || !owns(l, &f.text_indices)
            || masked(l.ink(), masks)
        {
            continue;
        }
        groups.entry(l.angle).or_default().push(l)
    }
    let mut out = vec![];
    for (angle, ls) in groups {
        let layout = layout::evidence(ls, s.size, angle, &[]);
        out.extend(layout.lanes.into_iter().map(|l| (angle, layout.width, l)))
    }
    out
}
/// 持续多行正文需要同时满足长度、栏边对齐和行间距三个条件。
fn body(s: &Source, f: &Form, masks: &[Box4], minimum: usize) -> Result<bool> {
    let alt;
    let items = if s.lines.is_empty() && !s.chars.is_empty() {
        alt = lines::build(&s.chars, s.size, 0, &[0., 90., 180., 270.], false)?;
        &alt
    } else {
        &s.lines
    };
    for (_, _, lane) in lanes(items, s, f, masks, true) {
        if lane.rows.len() < minimum {
            continue;
        }
        let em = median(lane.rows.iter().map(|r| r.h).collect());
        let width = (10. * em).max(0.6 * (lane.right - lane.left));
        let mut long = lane
            .rows
            .iter()
            .map(|r| r.b)
            .filter(|b| {
                b[2] - b[0] >= width
                    && ((b[0] - lane.left).abs() <= em || (b[2] - lane.right).abs() <= em)
            })
            .collect::<Vec<_>>();
        long.sort_by(|a, b| a[1].total_cmp(&b[1]));
        if long.windows(minimum).any(|group| {
            group
                .windows(2)
                .all(|pair| (-0.2 * em..=2. * em).contains(&(pair[1][1] - pair[0][3])))
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}
/// 每个掩码只认领最近的一条独立图题，共用一条题名的多面板仍按单图保留。
fn figures(s: &Source, f: &Form, masks: &[Box4]) -> bool {
    let captions = s
        .lines
        .iter()
        .filter(|l| {
            owns(l, &f.text_indices) && annotations::strong(&l.text) && !masked(l.ink(), masks)
        })
        .collect::<Vec<_>>();
    if captions.len() < 2 {
        return false;
    }
    let em = scale(s);
    let mut indices = HashSet::new();
    for &m in masks {
        let gap = |b: Box4| (m[1] - b[3]).abs().min((b[1] - m[3]).abs());
        if let Some(l) = captions
            .iter()
            .filter(|l| {
                geo::axis_overlap(m, l.bbox, 0, false) > 0.
                    && gap(l.bbox) <= 4. * em
                    && geo::overlap(l.bbox, m, false) < 0.5
            })
            .min_by(|a, b| gap(a.bbox).total_cmp(&gap(b.bbox)))
        {
            indices.insert(l.source_index);
        }
    }
    indices.len() >= 2
}
/// 只排除最底层、没有图片或文字且由大面积矩形组成的铺底。
fn underlay(s: &Source, f: &Form) -> bool {
    if f.paint_order != 0 || !f.text_indices.is_empty() || !f.image_bboxes.is_empty() {
        return false;
    }
    let mut paths = s
        .snap
        .paths
        .iter()
        .filter(|p| f.path_indices.contains(&p.source_index))
        .peekable();
    paths.peek().is_some()
        && paths.all(|p| {
            matches!(p.segment_count, 4 | 5) && geo::area(p.bbox) >= 0.7 * s.size[0] * s.size[1]
        })
        && s.lines.iter().any(|l| l.semantic_type.is_none())
}
type Edge = (i32, f64, f64);
/// 汇总长文本栏与同边横线，表示同版式页面可复用的归一化栏缘。
fn framework(s: &Source, f: &Form, masks: &[Box4]) -> Vec<Edge> {
    let mut result = lanes(&s.lines, s, f, masks, false)
        .into_iter()
        .map(|(angle, w, l)| (angle, l.left / w, l.right / w))
        .collect::<Vec<_>>();
    let w = s.size[0];
    let mut counts = HashMap::<[u64; 2], usize>::new();
    for p in &s.snap.paths {
        let b = p.bbox;
        if f.path_indices.contains(&p.source_index)
            && p.stroke_visible
            && b[3] - b[1] <= 2.
            && b[2] - b[0] >= 0.2 * w
        {
            *counts
                .entry([b[0], b[2]].map(|x| (round(x / w, 3) + 0.).to_bits()))
                .or_default() += 1
        }
    }
    result.extend(
        counts
            .into_iter()
            .filter(|(_, n)| *n >= 3)
            .map(|([l, r], _)| (0, f64::from_bits(l), f64::from_bits(r))),
    );
    result
}
/// 页面框每个方向均按百分之一的页面尺寸量化，同版式不同纸张大小也可匹配。
fn family(s: &Source, f: &Form) -> [u64; 4] {
    let b = f.declared_bbox.unwrap();
    std::array::from_fn(|i| (round(b[i] / s.size[i % 2], 2) + 0.).to_bits())
}
/// 结构判断使用所有方向的实际高度，缺少文字时以十点为默认参照。
fn scale(s: &Source) -> f64 {
    if s.lines.is_empty() {
        10.
    } else {
        median(s.lines.iter().map(|l| l.height(l.bbox)).collect())
    }
}
/// 对同版式的稀疏续页，近半数行须进入表格，且不能有成幅图形。
fn has_table(s: &mut Source, f: &Form, masks: &[Box4]) -> bool {
    if masks
        .iter()
        .any(|&b| geo::area(b) >= 0.05 * s.size[0] * s.size[1])
    {
        return false;
    }
    let selected = s
        .lines
        .iter()
        .filter(|l| l.semantic_type.is_none() && owns(l, &f.text_indices))
        .cloned()
        .collect::<Vec<_>>();
    if selected.len() < 6 {
        return false;
    }
    let count = selected.len();
    let paths = relative(s, f);
    let original = std::mem::replace(&mut s.lines, selected);
    let all = std::mem::replace(&mut s.snap.paths, paths);
    let boxes = std::mem::take(&mut s.snap.objects.form_bboxes);
    let members = regions::detect(s, masks)
        .into_iter()
        .flat_map(|c| c.line_indices)
        .collect::<HashSet<_>>();
    s.lines = original;
    s.snap.paths = all;
    s.snap.objects.form_bboxes = boxes;
    members.len() >= 6.max(count.div_ceil(2))
}
#[derive(Default)]
struct Decisions {
    expanded: HashSet<usize>,
    decorations: HashSet<usize>,
}
impl Decisions {
    /// 展开和忽略装饰都会移除外壳，只有展开会把内部路径提升一级。
    fn removed(&self, id: usize) -> bool {
        self.expanded.contains(&id) || self.decorations.contains(&id)
    }
    /// 父级未展开时保留整个调用。相同位置出现过不可信结构时避免复用任何精确成员。
    fn apply(mut self, s: &mut Source) {
        let forms = &s.snap.objects.form_infos;
        for f in forms {
            if f.parent_id.is_some_and(|p| !self.removed(p)) {
                self.expanded.remove(&f.instance_id);
                self.decorations.remove(&f.instance_id);
            }
        }
        let active = forms
            .iter()
            .filter(|f| {
                !self.removed(f.instance_id)
                    && f.parent_id.is_none_or(|id| self.removed(id))
                    && !s.raster.discarded.contains(&f.instance_id)
            })
            .collect::<Vec<_>>();
        let mut retained = vec![];
        let mut grouped =
            HashMap::<[u64; 4], (Box4, bool, BTreeSet<usize>, BTreeSet<usize>)>::new();
        for f in &active {
            if page(s, f) {
                retained.push(f.bbox)
            }
            let row = grouped
                .entry(f.bbox.map(|x| (x + 0.).to_bits()))
                .or_insert_with(|| (f.bbox, true, BTreeSet::new(), BTreeSet::new()));
            row.1 &= f.structure_valid;
            row.2.extend(&f.text_indices);
            row.3.extend(&f.path_indices)
        }
        retained.sort_by(|a, b| a.partial_cmp(b).unwrap());
        retained.dedup();
        s.roles.retained = retained;
        s.snap.objects.form_bboxes = active
            .iter()
            .map(|f| f.bbox)
            .filter(|&b| geo::area(b) > 0.)
            .collect();
        let mut rows = grouped.into_values().filter(|v| v.1).collect::<Vec<_>>();
        rows.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        (s.roles.members, s.roles.paths) = rows
            .into_iter()
            .map(|(b, _, ls, ps)| ((b, ls), (b, ps)))
            .unzip();
        if !self.expanded.is_empty() {
            let mut levels = HashMap::<usize, usize>::new();
            for f in forms
                .iter()
                .filter(|f| self.expanded.contains(&f.instance_id))
            {
                for &id in &f.path_indices {
                    *levels.entry(id).or_default() += 1
                }
            }
            for p in &mut s.snap.paths {
                p.form_depth = p
                    .form_depth
                    .saturating_sub(levels.get(&p.source_index).copied().unwrap_or(0))
            }
        }
    }
}
/// 先由充分正文或多图确立同类页面，再用已知栏缘判断稀疏页面，最后按调用树更新成员。
pub(crate) fn normalize(sources: &mut [Source]) -> Result<()> {
    let mut decisions = vec![];
    let mut families = HashMap::<[u64; 4], Vec<Edge>>::new();
    for s in &mut *sources {
        let mut d = Decisions::default();
        for i in 0..s.snap.objects.form_infos.len() {
            let f = &s.snap.objects.form_infos[i];
            if !page(s, f) {
                continue;
            }
            let f = f.clone();
            let m = masks(s, &f);
            if underlay(s, &f) {
                d.decorations.insert(f.instance_id);
            } else if body(s, &f, &m, 6)? || figures(s, &f, &m) {
                d.expanded.insert(f.instance_id);
                families
                    .entry(family(s, &f))
                    .or_default()
                    .extend(framework(s, &f, &m));
            }
        }
        decisions.push(d)
    }
    for (s, mut d) in sources.iter_mut().zip(decisions) {
        if s.snap.objects.form_infos.is_empty() {
            continue;
        }
        for i in 0..s.snap.objects.form_infos.len() {
            let f = &s.snap.objects.form_infos[i];
            if d.removed(f.instance_id) || !page(s, f) {
                continue;
            }
            if let Some(family) = families.get(&family(s, f)) {
                let f = f.clone();
                let m = masks(s, &f);
                let compatible = framework(s, &f, &m).iter().any(|(a, l, r)| {
                    family
                        .iter()
                        .any(|(v, x, y)| a == v && ((l - x).abs() <= 0.03 || (r - y).abs() <= 0.03))
                });
                if compatible && (body(s, &f, &m, 3)? || has_table(s, &f, &m)) {
                    d.expanded.insert(f.instance_id);
                }
            }
        }
        d.apply(s)
    }
    Ok(())
}
mod expand;
pub(crate) use expand::expandable;
