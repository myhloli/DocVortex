//! 只在页面确实重绘原件且没有独立墨迹被抹掉时接管位图和矢量图。
use super::*;
use docvortex_pdf::PdfDocument;
use lines::merge::intersects;
use std::collections::BTreeSet;
const LIMIT: usize = 4;

/// 局部重绘需贴住原图的一侧，并在垂直方向上覆盖原件全宽。
fn edge(b: Box4, r: Box4) -> bool {
    (0..2).any(|i| {
        let j = 1 - i;
        let w = b[i + 2] - b[i];
        let h = b[j + 2] - b[j];
        w > 0.
            && h > 0.
            && (r[j] - b[j]).abs().max((r[j + 2] - b[j + 2]).abs()) <= (0.015 * h).max(0.5)
            && (0.15..=0.8).contains(&((r[i + 2] - r[i]) / w))
            && (r[i] - b[i]).abs().min((r[i + 2] - b[i + 2]).abs()) <= (0.02 * w).max(0.5)
    })
}
/// 先排除其它图件、语义行和跨边界的文字，再请求原件渲染证明；每页限制取证次数。
pub(crate) fn resolve(
    s: &Source,
    graphics: &[Box4],
    fixed: &[Box4],
    links: &Ids,
    mut verify: impl FnMut(usize, Box4, Box4, Box4) -> Result<bool>,
) -> Result<(Vec<Box4>, Vec<Box4>, BTreeSet<usize>)> {
    let mut removed = vec![];
    let mut consumed = BTreeSet::new();
    let mut frames = vec![];
    let mut count = 0;
    for (i, &g) in graphics.iter().enumerate() {
        if count == LIMIT {
            break;
        }
        let candidates = s
            .images
            .iter()
            .copied()
            .filter(|&b| overlap(b, g, true) >= 0.5)
            .collect::<Vec<_>>();
        'pairs: for (j, &a) in candidates.iter().enumerate() {
            for &b in &candidates[j + 1..] {
                if count == LIMIT {
                    break 'pairs;
                }
                if removed.contains(&a) || removed.contains(&b) {
                    continue;
                }
                let (base, overlay) = if edge(a, b) {
                    (a, b)
                } else if edge(b, a) {
                    (b, a)
                } else {
                    continue;
                };
                let frame = geo::union_pair(base, overlay);
                if fixed
                    .iter()
                    .chain(&s.snap.objects.signature_bboxes)
                    .chain(
                        graphics
                            .iter()
                            .enumerate()
                            .filter_map(|(j, b)| (i != j).then_some(b)),
                    )
                    .chain(s.images.iter().filter(|&&r| r != a && r != b))
                    .any(|&r| intersects(r, frame) || intersects(r, g))
                {
                    continue;
                }
                if background(s, frame)
                    || s.lines.iter().any(|l| {
                        geo::contains(frame, geo::center(l.bbox))
                            && (l.semantic_type.is_some()
                                || links.contains(&l.source_index)
                                || overlap(l.ink(), frame, false) < 0.98)
                    })
                {
                    continue;
                }
                count += 1;
                if verify(s.page_index, base, overlay, g)? {
                    frames.push(frame);
                    removed.extend([a, b]);
                    consumed.insert(i);
                    break 'pairs;
                }
            }
        }
    }
    Ok((
        s.images
            .iter()
            .copied()
            .filter(|r| !removed.contains(r))
            .collect(),
        frames,
        consumed,
    ))
}
/// 仅独立、没有原生文字或位图子对象的纯路径 Form 可参与同一轮局部重绘判断。
fn pure(s: &Source, block: &Value) -> bool {
    block["content"] == ""
        && s.roles
            .paths
            .iter()
            .rev()
            .find(|p| p.0 == bbox(block))
            .is_some_and(|(_, paths)| {
                s.snap.objects.form_infos.iter().any(|f| {
                    f.structure_valid
                        && f.parent_id.is_none()
                        && !f.path_indices.is_empty()
                        && f.text_indices.is_empty()
                        && f.image_bboxes.is_empty()
                        && !s.roles.retained.contains(&f.bbox)
                        && f.path_indices == *paths
                })
            })
}
/// 小型嵌图全部落在底图内、文字均归嵌图所有时，让大图统一接管嵌图与标注。
fn insets(
    s: &Source,
    images: &[Box4],
    graph: &blocks::Output,
    protected: &[Box4],
) -> (Vec<Box4>, BTreeSet<usize>) {
    for &b in images {
        if !s.raster.insets.contains(&b) || protected.iter().any(|&r| intersects(b, r)) {
            continue;
        }
        let mut layers = vec![];
        for &r in images {
            if r != b && intersects(b, r) && !layers.contains(&r) {
                layers.push(r)
            }
        }
        let ids = graph
            .blocks
            .iter()
            .enumerate()
            .filter_map(|(i, v)| intersects(b, bbox(v)).then_some(i))
            .collect::<BTreeSet<_>>();
        if layers.is_empty()
            || ids.is_empty()
            || ids.iter().any(|i| {
                graph.blocks[*i]["type"] != "image" || graph.owners.get(i).is_none_or(Ids::is_empty)
            })
        {
            continue;
        }
        let mut boxes = layers
            .iter()
            .copied()
            .chain(ids.iter().map(|i| bbox(&graph.blocks[*i])));
        if boxes.clone().map(area).sum::<f64>() > 0.25 * area(b)
            || boxes.any(|r| overlap(r, b, false) < 0.995)
        {
            continue;
        }
        if !s.lines.iter().any(|l| {
            intersects(b, l.ink())
                && !ids
                    .iter()
                    .any(|i| graph.owners[i].contains(&l.source_index))
        }) {
            return (layers, ids);
        }
    }
    Default::default()
}
/// 按稳定序号重建图块成员表，释放被位图接管的行。
fn release(graph: &mut blocks::Output, ids: &BTreeSet<usize>) {
    let old = std::mem::take(&mut graph.owners);
    let mut before = 0;
    let mut after = 0;
    graph.blocks.retain(|_| {
        let i = before;
        before += 1;
        if ids.contains(&i) {
            if let Some(rows) = old.get(&i) {
                graph.claimed.retain(|r| !rows.contains(r))
            }
            return false;
        }
        if let Some(rows) = old.get(&i) {
            graph.owners.insert(after, rows.clone());
        }
        after += 1;
        true
    })
}
/// 在完整源上依次验证局部重绘与嵌图证据，返回待裁剪位图和已经证明的合并框。
pub(crate) fn plan(
    s: &Source,
    doc: Option<&PdfDocument>,
    graph: &mut blocks::Output,
    forms: &mut Vec<Value>,
    fixed: &[Box4],
    links: &Ids,
) -> Result<(Vec<Box4>, Vec<Box4>)> {
    let mut images = s.images.clone();
    let mut confirmed = vec![];
    if let Some(doc) = doc
        && images.len() >= 2
        && (!graph.blocks.is_empty() || !forms.is_empty())
    {
        let mut graphics = graph.blocks.iter().map(bbox).collect::<Vec<_>>();
        let mut blocked = fixed.to_vec();
        let mut indices = vec![];
        for (i, v) in forms.iter().enumerate() {
            if pure(s, v) {
                graphics.push(bbox(v));
                indices.push(i)
            } else {
                blocked.push(bbox(v))
            }
        }
        let (rest, frames, used) = resolve(s, &graphics, &blocked, links, |n, a, b, c| {
            doc.page(n)
                .map_err(|e| invalid(e.to_string()))?
                .verify_raster_repaint(a, b, c)
        })?;
        if !used.is_empty() {
            let mut i = 0;
            let count = graph.blocks.len();
            forms.retain(|_| {
                let j = i;
                i += 1;
                !indices
                    .iter()
                    .position(|&k| k == j)
                    .is_some_and(|k| used.contains(&(k + count)))
            });
            release(graph, &used);
            images = rest;
            confirmed = frames
        }
    }
    if !s.raster.insets.is_empty() && !graph.blocks.is_empty() {
        let blocked = fixed
            .iter()
            .copied()
            .chain(forms.iter().map(bbox))
            .chain(confirmed.iter().copied())
            .chain(s.snap.trusted.iter().copied())
            .chain(s.snap.objects.signature_bboxes.iter().copied())
            .collect::<Vec<_>>();
        let (layers, ids) = insets(s, &images, graph, &blocked);
        if !ids.is_empty() {
            release(graph, &ids);
            images.retain(|b| !layers.contains(b))
        }
    }
    Ok((images, confirmed))
}
/// 找到只有一块说明框覆盖的底图，独立恢复其可见像素；避开含其它图件或原生文字的混合区域。
pub(crate) fn underlays(
    s: &Source,
    doc: &PdfDocument,
    images: &[Box4],
    forms: &mut [Value],
    other: &[Box4],
) -> Result<()> {
    let page = s.size[0] * s.size[1];
    if page == 0. {
        return Ok(());
    }
    let mut count = 0;
    for i in 0..forms.len() {
        let note = bbox(&forms[i]);
        let mut candidates = images
            .iter()
            .copied()
            .filter(|&b| overlap(b, note, true) >= 0.5);
        let Some(b) = candidates.next() else { continue };
        if candidates.next().is_some()
            || !(0.01..=0.55).contains(&(area(b) / page))
            || overlap(note, b, false) < 0.995
            || area(note) > 0.4 * area(b)
        {
            continue;
        }
        if images.iter().any(|&r| r != b && overlap(b, r, true) >= 0.1)
            || forms
                .iter()
                .enumerate()
                .any(|(j, v)| j != i && overlap(b, bbox(v), true) >= 0.1)
            || other.iter().any(|&r| overlap(b, r, true) >= 0.1)
        {
            continue;
        }
        let mut local = s
            .lines
            .iter()
            .filter(|l| !l.blank() && overlap(l.ink(), b, false) >= 0.5)
            .peekable();
        if local.peek().is_none() || local.any(|l| overlap(l.ink(), note, false) < 0.95) {
            continue;
        }
        count += 1;
        if let Some(payload) = doc
            .visible_callout_underlay(s.page_index, b, note, unit(b, s.size))?
            .filter(|p| !p.is_empty())
        {
            forms[i]["_callout_underlay"] = json!({"type":"image","bbox":b,"angle":0,"content":"","_visible_raster_payload":payload})
        }
        if count == LIMIT {
            break;
        }
    }
    Ok(())
}
