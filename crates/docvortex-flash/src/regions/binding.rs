//! 续表、紧字框短题和横线证据的归属，统一在所有补充网格去重后进行。
use super::*;
use bands::Edge;

/// 续表行位于连通网格上方且无第二种可能时，从表体移到题名。
pub(super) fn continuations(s: &Source, cs: &mut [Candidate]) {
    let angles = s
        .lines
        .iter()
        .filter(|l| notes::CONTINUED.is_match(l.text.trim()))
        .map(|l| l.angle)
        .collect::<BTreeSet<_>>();
    for angle in angles {
        let fs = rules::fragments(s.lines.iter().filter(|l| l.angle == angle), s.size);
        let em = rules::em(&fs);
        let grids = rules::grids(&rules::axes(&s.drawings, s.size, angle), em)
            .into_iter()
            .filter_map(|g| union(g.iter().map(|r| r.bbox)))
            .collect::<Vec<_>>();
        let lines = fs
            .iter()
            .filter(|f| notes::CONTINUED.is_match(f.line.text.trim()))
            .collect::<Vec<_>>();
        for c in cs.iter_mut().filter(|c| c.angle == angle) {
            let Some(grid) = grids
                .iter()
                .copied()
                .rev()
                .filter(|&b| {
                    geo::axis_overlap(b, c.local_bbox, 0, true) >= 0.9
                        && geo::overlap(b, c.local_bbox, true) >= 0.9
                })
                .max_by(|&a, &b| geo::area(a).total_cmp(&geo::area(b)))
            else {
                continue;
            };
            let mut possible = lines.iter().filter(|f| {
                f.b[3] <= grid[1] + 0.25 * em
                    && (-0.25 * em..=3. * em).contains(&(grid[1] - f.b[3]))
                    && geo::axis_overlap(f.b, grid, 0, true) >= 0.8
            });
            let Some(f) = possible.next() else { continue };
            if possible.next().is_some() {
                continue;
            }
            let l = f.line;
            if let Some(a) = c.annotations.iter_mut().find(|a| a.kind == "caption") {
                a.bbox = geo::union_pair(a.bbox, l.bbox);
                a.line_indices.insert(l.source_index);
                a.line_bboxes.insert(l.source_index, l.bbox);
            } else {
                c.annotations
                    .push(Annotation::from_lines("caption", [l]).unwrap())
            }
            c.line_indices.remove(&l.source_index);
            let core = geo::inverse(grid, s.size, angle);
            c.core_bbox = Some(core);
            c.local_bbox = geo::union_pair(grid, f.b);
            c.bbox = geo::union_pair(core, l.bbox);
        }
    }
}
/// 汉字松框异常偏高时使用实际墨迹确定短题，上方同行出现其它文字即放弃归属。
pub(super) fn short(s: &Source, cs: &mut [Candidate]) {
    static TEXT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[\u4e00-\u9fff]{8,35}$").unwrap());
    if cs.is_empty() || !s.inflated() {
        return;
    }
    let em = median(
        s.chars
            .iter()
            .filter(|c| cjk(c))
            .map(|c| width(c.bbox.0))
            .collect(),
    );
    let boxes = s
        .lines
        .iter()
        .map(|l| {
            (
                l.source_index,
                union(l.chars.iter().filter_map(|c| c.tight_bbox.flatten())).unwrap_or(l.bbox),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let mut owned = cs
        .iter()
        .flat_map(|c| &c.annotations)
        .flat_map(|a| a.line_indices.iter().copied())
        .collect::<BTreeSet<_>>();
    for c in cs.iter_mut().filter(|c| c.angle == 0) {
        let b = c.core();
        for l in &s.lines {
            let i = l.source_index;
            let p = boxes[&i];
            if owned.contains(&i)
                || l.angle != 0
                || !TEXT.is_match(l.text.trim())
                || b[1] - p[3] <= 0.
                || b[1] - p[3] > 1.25 * em
                || (p[0] - b[0]).abs() > em
                || width(p) >= 0.6 * width(b)
            {
                continue;
            }
            if s.lines.iter().any(|other| {
                let v = boxes[&other.source_index];
                !std::ptr::eq(l, other)
                    && (cy(v) - cy(p)).abs() <= 0.5 * em
                    && (b[0]..=b[2]).contains(&cx(v))
            }) {
                continue;
            }
            c.annotations.push(Annotation {
                kind: "caption".into(),
                bbox: p,
                line_indices: BTreeSet::from([i]),
                line_bboxes: BTreeMap::from([(i, p)]),
            });
            c.line_indices.insert(i);
            owned.insert(i);
        }
    }
}
/// 同一题名优先使用表体外的证据。水平位置和顶底边同时唯一匹配才交给后续物化器。
pub(super) fn rules(
    s: &Source,
    cs: &[Candidate],
    edges: BTreeMap<i32, Vec<Edge>>,
    owners: &mut merge::Owners,
) {
    for (angle, links) in edges {
        if links.is_empty() {
            continue;
        }
        let bodies = cs
            .iter()
            .enumerate()
            .filter(|(_, c)| c.angle == angle)
            .map(|(i, c)| (i, geo::rotate(c.core(), s.size, angle)))
            .collect::<Vec<_>>();
        type LabelMatches = (Box4, BTreeSet<(bool, usize, bool)>);
        let mut labels = Vec::<LabelMatches>::new();
        for (label, edge, above, em, outside) in links {
            for &(i, b) in &bodies {
                if (b[0] - edge[0]).abs().max((b[2] - edge[2]).abs()) > em
                    || (b[if above { 1 } else { 3 }] - cy(edge)).abs() > em
                {
                    continue;
                }
                if let Some((_, items)) = labels.iter_mut().find(|v| v.0 == label) {
                    items.insert((outside, i, above));
                } else {
                    labels.push((label, BTreeSet::from([(outside, i, above)])))
                }
            }
        }
        for (label, choices) in labels {
            let anchored = choices.iter().any(|v| v.0);
            let mut filtered = choices.into_iter().filter(|v| v.0 == anchored);
            if let Some((_, i, above)) = filtered.next()
                && filtered.next().is_none()
            {
                owners.entry(i as i64).or_default().push((label, above))
            }
        }
    }
}
