//! Form 图件通过对象来源和覆盖范围确认归属，内含矢量、字符证据充分时才裁去空白。
use super::*;

/// 复用原件映射到裁剪后的框，遇到相同位置覆盖既有记录。
fn inherit(items: &mut Vec<(Box4, std::collections::BTreeSet<usize>)>, original: Box4, b: Box4) {
    if original == b {
        return;
    }
    if let Some(ids) = items.iter().find(|v| v.0 == original).map(|v| v.1.clone()) {
        if let Some(v) = items.iter_mut().find(|v| v.0 == b) {
            v.1 = ids
        } else {
            items.push((b, ids))
        }
    }
}
/// 至少两个内部路径、四件图元且留下足够面积时，用可见边界替换声明框。
fn tighten(s: &Source, b: Box4) -> Box4 {
    let paths = s.roles.paths.iter().find(|v| v.0 == b);
    let mut boxes = s
        .snap
        .paths
        .iter()
        .filter(|p| {
            p.form_depth > 0
                && geo::overlap(p.bbox, b, false) >= 0.9
                && paths.is_none_or(|v| v.1.contains(&p.source_index))
        })
        .map(|p| p.bbox)
        .collect::<Vec<_>>();
    if boxes.len() < 2 {
        return b;
    }
    boxes.extend(
        s.drawings
            .iter()
            .map(|d| d.bbox)
            .filter(|&r| geo::overlap(r, b, false) >= 0.9),
    );
    if boxes.len() < 4 {
        return b;
    }
    boxes.extend(s.lines.iter().filter_map(|l| owned(s, l, b)));
    let ids = s.roles.members.iter().find(|v| v.0 == b);
    for c in &s.chars {
        if !c.text.trim_matches(ucd::is_space).is_empty()
            && let Some(r) = geo::normalize(c.tight_bbox.flatten(), false)
            && geo::overlap(r, b, false) >= 0.99
            && ids.is_none_or(|v| char_ids(c).iter().any(|i| v.1.contains(i)))
        {
            boxes.push(r)
        }
    }
    geo::clip(union(boxes), s.size)
        .filter(|&r| {
            width(r) >= 0.5 * width(b).max(0.1)
                && height(r) >= 0.5 * height(b).max(0.1)
                && geo::area(r) >= 0.25 * geo::area(b)
        })
        .unwrap_or(b)
}
/// 常规 Form 限定页面占比；由保留的结构对象直接证明的整页图允许超出上限。
pub(crate) fn select(s: &mut Source) -> Vec<Box4> {
    let area = s.size[0].max(0.) * s.size[1].max(0.);
    if area <= 0. || s.snap.objects.form_bboxes.is_empty() {
        return vec![];
    }
    let em = s.median_height(1.);
    let mut out = vec![];
    for &r in &s.snap.objects.form_bboxes {
        let Some(b) = geo::clip(geo::normalize(Some(r), false), s.size) else {
            continue;
        };
        let fraction = geo::area(b) / area;
        if fraction < 0.01
            || fraction > 0.8 && !s.snap.objects.form_infos.iter().any(|f| f.bbox == r)
            || side(b) < 4. * em
        {
            continue;
        }
        let rows = s
            .lines
            .iter()
            .filter(|l| owned(s, l, b).is_some())
            .map(|l| l.visual_row_id.map_or(l.source_index, |i| i as i64))
            .collect::<HashSet<_>>();
        if rows.len() < 2
            && s.drawings
                .iter()
                .filter(|d| geo::overlap(d.bbox, b, false) >= 0.9)
                .count()
                < 4
        {
            continue;
        }
        let t = tighten(s, b);
        inherit(&mut s.roles.members, r, t);
        inherit(&mut s.roles.paths, r, t);
        out.push(t);
    }
    out.sort_by(by_position);
    out
}
/// 只在同一重复面板内延续与来源行字号和左边界一致的署名文字。
fn credits(s: &Source, boxes: &[Box4]) -> HashMap<i64, usize> {
    let mut owners = HashMap::new();
    if !s.lines.iter().any(|l| annotations::footnote(&l.text)) {
        return owners;
    }
    for f in s
        .snap
        .objects
        .form_infos
        .iter()
        .filter(|f| !f.path_indices.is_empty())
    {
        let Some(index) = boxes.iter().position(|&b| {
            b == f.bbox
                || !f.text_indices.is_empty()
                    && s.roles
                        .members
                        .iter()
                        .any(|r| r.0 == b && r.1 == f.text_indices)
                    && geo::overlap(b, f.bbox, false) >= 0.99
        }) else {
            continue;
        };
        let Some(panel) = forms::panel(s, f) else {
            continue;
        };
        let mut inside = s
            .lines
            .iter()
            .filter(|l| l.angle == 0 && geo::overlap(l.bbox, panel, false) >= 0.99)
            .collect::<Vec<_>>();
        inside.sort_by(|a, b| order(a.bbox, b.bbox));
        let mut prev = None;
        for l in inside {
            let b = l.bbox;
            let h = l.height(b);
            if annotations::footnote(&l.text)
                || prev.is_some_and(|p: &Item| {
                    (-0.2 * h..=0.65 * h).contains(&(b[1] - p.bbox[3]))
                        && (b[0] - p.bbox[0]).abs() <= 0.5 * h
                        && (h - p.height(p.bbox)).abs() <= 0.2 * h
                })
            {
                owners.insert(l.source_index, index);
                prev = Some(l)
            } else {
                prev = None
            }
        }
    }
    owners
}
/// 图中网格线已包含于大裁片时不单独输出，文字只分配给面积最小的有效容器。
pub(crate) fn build(s: &Source, boxes: &[Box4], taken: &Ids) -> Result<Blocks> {
    if boxes.is_empty() {
        return Ok(Default::default());
    }
    let forms = &s.snap.objects.form_infos;
    let boxes = boxes
        .iter()
        .copied()
        .filter(|&b| {
            !forms.iter().any(|f| f.bbox == b && f.parallel_rules_only)
                || forms.iter().any(|f| f.bbox == b && !f.parallel_rules_only)
                || !boxes.iter().any(|&c| {
                    geo::area(c) >= 4. * geo::area(b) && geo::overlap(b, c, false) >= 0.999
                })
        })
        .collect::<Vec<_>>();
    let mut by_id = vec![vec![]; boxes.len()];
    let credits = credits(s, &boxes);
    let mut claimed = Ids::new();
    for l in s.lines.iter().filter(|l| !taken.contains(&l.source_index)) {
        if let Some(i) = boxes
            .iter()
            .enumerate()
            .filter(|&(_, &b)| owned(s, l, b).is_some())
            .min_by(|a, b| geo::area(*a.1).total_cmp(&geo::area(*b.1)))
            .map(|(i, _)| i)
            .or_else(|| credits.get(&l.source_index).copied())
        {
            by_id[i].push(l);
            claimed.insert(l.source_index);
        }
    }
    let mut blocks = vec![];
    for (b, members) in boxes.into_iter().zip(by_id) {
        let mut block =
            json!({"type":"image","bbox":b,"angle":0,"content":content(&members,s.size,false)?});
        lines::retain_members(&mut block, members.into_iter(), s.roles.diagnostics);
        blocks.push(block)
    }
    blocks.sort_by(|a, b| order(bbox(a), bbox(b)));
    Ok((blocks, claimed))
}
/// 整体 Form 的图中小表不能单独抢占图体的一部分。
pub(crate) fn supersedes(form: Box4, b: Box4) -> bool {
    geo::area(form) > 0.
        && geo::area(b) < 0.5 * geo::area(form)
        && geo::overlap(b, form, false) >= 0.9
}
