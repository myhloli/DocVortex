//! 对仅由路径组成的公式，在栏内识别字形、分数线与独立编号，再排除出版物边缘的图标。
use super::*;
use geo::{axis_overlap, overlap};
use lines::{Row, lanes::Lane};
pub(crate) mod evidence;
mod numbers;
struct Component<'a> {
    lane: usize,
    paths: Vec<&'a PdfPathInfo>,
    b: Box4,
    hosts: BTreeSet<i64>,
}
struct Candidate<'a> {
    lane: usize,
    b: Box4,
    ids: HashSet<usize>,
    numbered: bool,
    label: Option<&'a Item>,
}
/// 依据横向覆盖率、中心距离和原栏序确定唯一归属。
fn owner(b: Box4, lanes: &[Lane], em: f64) -> Option<usize> {
    let x = cx(b);
    let t = 0.75 * em;
    lanes
        .iter()
        .enumerate()
        .filter(|(_, r)| (r.left - t..=r.right + t).contains(&x))
        .map(|(i, r)| {
            let length = (b[2].min(r.right) - b[0].max(r.left)).max(0.);
            (
                -length / width(b).max(0.1),
                (x - (r.left + r.right) / 2.).abs(),
                i,
            )
        })
        .min_by(|a, b| a.partial_cmp(b).unwrap())
        .map(|v| v.2)
}
/// 每个栏内独立连通相交的扩展字形，确保内容流逆序绘制时成员仍按原始序号稳定输出。
fn components<'a>(paths: &'a [PdfPathInfo], lanes: &[Lane], em: f64) -> Vec<Component<'a>> {
    let mut bins = vec![vec![]; lanes.len()];
    for p in paths
        .iter()
        .filter(|p| p.form_depth == 0 && p.fill_visible && !p.stroke_visible)
    {
        let b = p.bbox;
        let Some(i) = owner(b, lanes, em) else {
            continue;
        };
        if width(b) <= 3. * em && height(b) <= 3. * em
            || height(b) <= 0.2 * em && width(b) <= (lanes[i].right - lanes[i].left).max(0.1) + em
        {
            bins[i].push(p)
        }
    }
    let mut out = vec![];
    for (lane, mut members) in bins.into_iter().enumerate() {
        members.sort_by_key(|p| p.source_index);
        let boxes = members
            .iter()
            .map(|p| expand(p.bbox, 0.5 * em))
            .collect::<Vec<_>>();
        for group in graphics::connect(&boxes, 0., lines::merge::intersects) {
            let paths = group.iter().map(|&i| members[i]).collect::<Vec<_>>();
            let b = union(paths.iter().map(|p| p.bbox)).unwrap();
            out.push(Component {
                lane,
                b,
                paths,
                hosts: BTreeSet::new(),
            })
        }
    }
    out.sort_by(|a, b| {
        a.b[1]
            .total_cmp(&b.b[1])
            .then_with(|| a.b[0].total_cmp(&b.b[0]))
            .then_with(|| a.paths[0].source_index.cmp(&b.paths[0].source_index))
    });
    out
}
/// 公式核心必须包含足够的复杂轮廓，并在横向上独立于同栏正文。
fn core(c: &Component, lane: &Lane, em: f64, h: f64, fixed: &[Box4]) -> bool {
    let n = c.paths.len();
    let b = c.b;
    let w = width(b);
    let ht = height(b);
    let complex = c.paths.iter().filter(|p| p.segment_count >= 8).count();
    if n < 5
        || complex * 2 < n
        || complex < 5 && (complex < 4 || !evidence::math(&c.paths, b, &[], em))
    {
        return false;
    }
    if w < 2.5 * em
        || !(0.6 * em..=8. * em).contains(&ht)
        || w < 1.4 * ht
        || b[3] <= 0.05 * h
        || b[1] >= h - 0.05 * h
        || fixed.iter().any(|&v| overlap(b, v, true) >= 0.5)
    {
        return false;
    }
    !lane.rows.iter().any(|r| {
        marker(&r.line.text).is_none()
            && (overlap(b, r.b, false) >= 0.2
                || axis_overlap(b, r.b, 1, true) >= 0.5 && (b[0] - r.b[2]).max(r.b[0] - b[2]) <= em)
    })
}
/// 未编号的行末为短横、下方只有一个同行起点的长算式时，把两行作为同一公式。
fn join(candidates: &mut Vec<Candidate>, parts: &[Component], rows: &[Row], em: f64) {
    let mut removed = HashSet::new();
    for i in 0..candidates.len() {
        let first = &candidates[i];
        let b = first.b;
        if removed.contains(&i) || first.numbered || !(8. * em..=15. * em).contains(&width(b)) {
            continue;
        }
        let Some(last) = parts
            .iter()
            .flat_map(|c| c.paths.iter())
            .filter(|p| first.ids.contains(&p.source_index))
            .map(|p| p.bbox)
            .min_by(|a, b| b[2].total_cmp(&a[2]))
        else {
            continue;
        };
        if !(0.65 * em..=1.2 * em).contains(&width(last))
            || !(0.12 * em..=0.4 * em).contains(&height(last))
            || width(last) < 2.5 * height(last)
            || (cy(last) - cy(b)).abs() > 0.2 * em
        {
            continue;
        }
        let mut following = candidates.iter().enumerate().filter(|(j, v)| {
            *j != i
                && !removed.contains(j)
                && !v.numbered
                && v.lane == first.lane
                && (v.b[0] - b[0]).abs() <= 0.5 * em
                && (0.0..=1.3 * em).contains(&(v.b[1] - b[3]))
                && width(v.b) >= 3. * width(b)
                && !rows.iter().any(|r| {
                    b[3] < cy(r.b) && cy(r.b) < v.b[1] && axis_overlap(r.b, v.b, 0, true) >= 0.2
                })
        });
        if let Some((j, v)) = following.next()
            && following.next().is_none()
        {
            let combined = geo::union_pair(b, v.b);
            let ids = std::mem::take(&mut candidates[j].ids);
            candidates[i].ids.extend(ids);
            candidates[i].b = combined;
            removed.insert(j);
        }
    }
    let mut count = 0;
    candidates.retain(|_| {
        count += 1;
        !removed.contains(&(count - 1))
    })
}
/// 依次认领轮廓、规则线与两类编号，返回公式块和唯一需要从可编辑文字中移除的编号索引。
pub(crate) fn build(
    s: &Source,
    fixed: &[Box4],
    taken: &BTreeSet<i64>,
) -> (Vec<Value>, BTreeSet<i64>) {
    let rows = s
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.angle == 0 && !taken.contains(&l.source_index))
        .map(|(i, l)| Row::at(i, l, s.size))
        .collect::<Vec<_>>();
    if rows.len() < 3 || s.snap.paths.is_empty() {
        return Default::default();
    }
    let em = median(rows.iter().map(|r| r.h).collect());
    if em <= 0. {
        return Default::default();
    }
    let lanes = lines::lanes::infer(&rows, s.size[0], em, true)
        .into_iter()
        .filter(|v| !v.span && v.rows.len() >= 3)
        .collect::<Vec<_>>();
    if lanes.is_empty() {
        return Default::default();
    }
    let mut parts = components(&s.snap.paths, &lanes, em);
    let mut candidates = vec![];
    for c in &mut parts {
        let lane = &lanes[c.lane];
        c.hosts = evidence::inline(c, lane, em, fixed);
        if !c.hosts.is_empty() || core(c, lane, em, s.size[1], fixed) {
            candidates.push(Candidate {
                lane: c.lane,
                b: c.b,
                ids: c.paths.iter().map(|p| p.source_index).collect(),
                numbered: false,
                label: None,
            })
        }
    }
    if candidates.is_empty() {
        return Default::default();
    }
    let claimed = numbers::attach(&mut candidates, &parts, &lanes, em, taken);
    join(&mut candidates, &parts, &rows, em);
    candidates.sort_by(|a, b| {
        a.b[1]
            .total_cmp(&b.b[1])
            .then_with(|| a.b[0].total_cmp(&b.b[0]))
    });
    let mut blocks = vec![];
    for v in candidates {
        let Some(b) = geo::clip(Some(expand(v.b, (0.1 * em).min(1.5))), s.size) else {
            continue;
        };
        let mut block = json!({"type":"equation","bbox":b,"angle":0,"content":""});
        if cy(b) < 0.085 * s.size[1] || cy(b) > 0.9 * s.size[1] {
            let paths = s
                .snap
                .paths
                .iter()
                .filter(|p| v.ids.contains(&p.source_index))
                .collect::<Vec<_>>();
            if !v.numbered && evidence::decoration(&paths) && !evidence::math(&paths, b, &rows, em)
            {
                if s.roles
                    .publications
                    .iter()
                    .copied()
                    .chain(
                        rows.iter()
                            .filter(|r| roles::publication(&r.line.text))
                            .map(|r| r.b),
                    )
                    .any(|r| distance(r, b) <= 8. * em || axis_overlap(r, b, 1, true) >= 0.5)
                {
                    block["type"] = "image".into()
                }
                block["_vector_shape"] = evidence::signature(&paths, b);
                block["_vector_edge_decoration"] = true.into();
            }
        }
        if let Some(l) = v.label {
            lines::retain_members(&mut block, std::iter::once(l), s.roles.diagnostics)
        }
        let hosts = parts
            .iter()
            .filter(|c| {
                !c.hosts.is_empty() && c.paths.iter().all(|p| v.ids.contains(&p.source_index))
            })
            .flat_map(|c| c.hosts.iter().copied())
            .collect::<BTreeSet<_>>();
        if !hosts.is_empty() {
            block["_inline_formula_prose_sources"] = json!(hosts)
        }
        blocks.push(block)
    }
    (blocks, claimed)
}

#[cfg(feature = "validation")]
mod replay;
#[cfg(feature = "validation")]
pub(crate) use replay::vector_context;
