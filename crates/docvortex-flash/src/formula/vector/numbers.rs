//! 分数线和编号按几何证据只能归属于同栏内的一个公式。
use super::*;
/// 路径编号需要靠近右边缘，或在局部同时出现笔画形状匹配的两侧括号。
fn number(c: &Component, lane: &Lane, em: f64) -> Option<bool> {
    let b = c.b;
    if !(3..=6).contains(&c.paths.len())
        || c.paths.iter().any(|p| p.segment_count < 8)
        || !(0.5 * em..=2. * em).contains(&width(b))
        || !(0.6 * em..=1.5 * em).contains(&height(b))
    {
        return None;
    }
    if height(b) <= 1.4 * em && (lane.right - b[2]).abs() <= 1.5 * em {
        return Some(false);
    }
    let mut paths = c.paths.clone();
    paths.sort_by(|l, r| l.bbox[0].total_cmp(&r.bbox[0]));
    let a = paths[0].bbox;
    let z = paths.last().unwrap().bbox;
    (height(a) >= 2.5 * width(a)
        && height(z) >= 2.5 * width(z)
        && (a[1] - z[1]).abs() <= 0.15 * em
        && (a[3] - z[3]).abs() <= 0.15 * em
        && (width(a) - width(z)).abs() <= 0.15 * em)
        .then_some(true)
}
/// 先按垂直交叠选择，次按中心距离和水平间隙。左编号必须在局部有唯一的右侧目标。
fn owner(
    candidates: &[Candidate],
    lane: usize,
    b: Box4,
    em: f64,
    left: bool,
    right: bool,
    local: bool,
) -> Option<usize> {
    let mut choices = vec![];
    for (i, c) in candidates.iter().enumerate() {
        if c.lane != lane || c.numbered {
            continue;
        }
        let ratio = axis_overlap(c.b, b, 1, true);
        let before = left && b[2] <= c.b[0] && c.b[0] - b[2] <= 3. * em;
        if b[0] < c.b[2] && !before || ratio < 0.6 || left && !right && c.b[0] < b[2] {
            continue;
        }
        let gap = if before {
            c.b[0] - b[2]
        } else {
            (b[0] - c.b[2]).max(0.)
        } / em.max(0.1);
        if local && gap > 4. {
            continue;
        }
        choices.push((-ratio, (cy(c.b) - cy(b)).abs(), gap, i))
    }
    if left && !right && choices.len() != 1 {
        return None;
    }
    choices
        .into_iter()
        .min_by(|a, b| a.partial_cmp(b).unwrap())
        .map(|v| v.3)
}
/// 先附加紧贴的水平规则线和轮廓编号，最后匹配可编辑编号并保留其真实文字成员。
pub(super) fn attach<'a>(
    candidates: &mut [Candidate<'a>],
    parts: &[Component],
    lanes: &[Lane<'a>],
    em: f64,
    taken: &BTreeSet<i64>,
) -> BTreeSet<i64> {
    let mut used = candidates
        .iter()
        .flat_map(|c| c.ids.iter().copied())
        .collect::<HashSet<_>>();
    for numbering in [false, true] {
        for c in parts {
            if c.paths.iter().any(|p| used.contains(&p.source_index)) {
                continue;
            }
            let b = c.b;
            let goal = if numbering {
                let Some(local) = number(c, &lanes[c.lane], em) else {
                    continue;
                };
                owner(candidates, c.lane, b, em, false, true, local)
            } else {
                if c.paths.iter().any(|p| height(p.bbox) > 0.2 * em) {
                    continue;
                }
                candidates
                    .iter()
                    .enumerate()
                    .filter(|(_, v)| {
                        v.lane == c.lane
                            && distance(v.b, b) <= 0.5 * em
                            && axis_overlap(v.b, b, 0, true) >= 0.5
                    })
                    .map(|(i, v)| (distance(v.b, b), (cy(b) - cy(v.b)).abs(), i))
                    .min_by(|a, b| a.partial_cmp(b).unwrap())
                    .map(|v| v.2)
            };
            if let Some(i) = goal {
                let dest = &mut candidates[i];
                dest.b = geo::union_pair(dest.b, b);
                dest.numbered = numbering;
                for p in &c.paths {
                    used.insert(p.source_index);
                    dest.ids.insert(p.source_index);
                }
            }
        }
    }
    let mut result = BTreeSet::new();
    for (i, lane) in lanes.iter().enumerate() {
        let mut rows = lane.rows.clone();
        rows.sort_by(|a, b| {
            a.b[1]
                .total_cmp(&b.b[1])
                .then_with(|| a.b[0].total_cmp(&b.b[0]))
        });
        for row in rows {
            let l = row.line;
            let b = row.b;
            if taken.contains(&l.source_index)
                || marker(&l.text).is_none()
                || !(0.6 * em..=1.4 * em).contains(&height(b))
            {
                continue;
            }
            let right =
                (0.5 * em..=2. * em).contains(&width(b)) && (lane.right - b[2]).abs() <= 1.5 * em;
            let left = (0.5 * em..=4. * em).contains(&width(b))
                && (lane.left - b[0]).abs() <= 1.5 * em
                && l.semantic_type.is_none();
            if (left || right)
                && let Some(k) = owner(candidates, i, b, em, left, right, false)
            {
                let dest = &mut candidates[k];
                dest.b = geo::union_pair(dest.b, b);
                dest.numbered = true;
                dest.label = Some(l);
                result.insert(l.source_index);
            }
        }
    }
    result
}
