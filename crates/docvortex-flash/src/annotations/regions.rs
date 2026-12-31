//! 将共享成员的父块联成图表区域。区域内部先排前置题名，再排正文和后置注释。
use super::*;
/// 联合父块的重叠集合，保留先前归属的插入顺序。
fn groups(assignments: &Relations, parents: &[Parent]) -> Vec<(BTreeSet<usize>, Relations)> {
    let mut out = Vec::<(BTreeSet<usize>, Relations)>::new();
    for (&i, &r) in assignments {
        let mut ids = parents[r.parent]
            .ids
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        let mut relations = Relations::from([(i, r)]);
        for j in (0..out.len()).rev() {
            if !ids.is_disjoint(&out[j].0) {
                let (prior, related) = out.remove(j);
                ids.extend(prior);
                relations.extend(related);
            }
        }
        out.push((ids, relations));
    }
    out
}
/// 沿注释方向先比较图例带或左上角，再以输入次序打破平局。
pub(super) fn by_local(ids: &mut [usize], blocks: &[Assembled], size: Size) {
    let key = |i: usize| {
        let v = &blocks[i];
        if let [y, x] = v.array("_legend_sort_band")
            && let (Some(y), Some(x)) = (y.as_f64(), x.as_f64())
        {
            return [y, x];
        }
        local(v, size, v.direction()).map_or([f64::INFINITY; 2], |b| [b[1], b[0]])
    };
    ids.sort_by(|&i, &j| key(i).partial_cmp(&key(j)).unwrap().then(i.cmp(&j)));
}
/// 仅相邻栏中同侧同高的图注可以并成一行，行内按起点从左到右排列。
fn rows(indices: &[usize], blocks: &[Assembled], size: Size, relations: &Relations) -> Vec<usize> {
    let mut positioned = vec![];
    let mut rest = vec![];
    for &i in indices {
        let v = &blocks[i];
        if let Some(b) = v.first_local(size, v.direction()) {
            positioned.push((i, b, line_height(v, size)))
        } else {
            rest.push(i)
        }
    }
    positioned.sort_by(|&(i, a, _), &(j, b, _)| {
        [a[1], a[0]]
            .partial_cmp(&[b[1], b[0]])
            .unwrap()
            .then(i.cmp(&j))
    });
    let mut groups = Vec::<Vec<(usize, Box4, f64)>>::new();
    for item @ (i, b, h) in positioned {
        let dir = relations[&i].dir;
        if let Some(row) = groups.last_mut()
            && matches!(dir, Above | Below)
            && row.iter().all(|&(j, _, _)| {
                relations[&j].dir == dir && expand::distinct(&blocks[i], &blocks[j])
            })
        {
            let y = median(row.iter().map(|v| v.1[1]).collect());
            let ph = median(row.iter().map(|v| v.2).collect());
            if (b[1] - y).abs() <= 0.25 * ((ph + h) / 2.) {
                row.push(item);
                continue;
            }
        }
        groups.push(vec![item]);
    }
    let mut out = vec![];
    for mut row in groups {
        row.sort_by(|&(i, a, _), &(j, b, _)| a[..2].partial_cmp(&b[..2]).unwrap().then(i.cmp(&j)));
        out.extend(row.into_iter().map(|v| v.0));
    }
    by_local(&mut rest, blocks, size);
    out.extend(rest);
    out
}
/// 联合表内的子题名紧随各自表格，余下图注按行合并，脚注排在区域末尾。
pub(super) fn build(
    blocks: &[Assembled],
    size: Size,
    parents: &[Parent],
    assignments: &Relations,
) -> Vec<Vec<usize>> {
    let mut regions = vec![];
    for (ids, relations) in groups(assignments, parents) {
        let (mut leading, mut trailing, mut notes) = (vec![], vec![], vec![]);
        for (&i, r) in &relations {
            if blocks[i].kind() == "footnote" {
                notes.push(i)
            } else if matches!(r.dir, Above | Left) {
                leading.push(i)
            } else {
                trailing.push(i)
            }
        }
        let mut out = rows(&leading, blocks, size, &relations);
        let angle = blocks[*ids.first().unwrap()].direction();
        let mut bodies = vec![];
        let mut boxes = vec![];
        for i in ids {
            if let Some(b) = local(&blocks[i], size, angle) {
                bodies.push(i);
                boxes.push(Some(b));
            }
        }
        for k in docvortex_common::xycut::order(&boxes, Default::default()) {
            let i = bodies[k];
            out.push(i);
            if blocks[i].kind() != "table" {
                continue;
            }
            let panels = trailing
                .iter()
                .copied()
                .filter(|&j| {
                    parents[relations[&j].parent].ids == [i]
                        && re!(r"^\s*\([a-z]\)\s+\S").is_match(blocks[j].text())
                })
                .collect::<Vec<_>>();
            out.extend(rows(&panels, blocks, size, &relations));
            trailing.retain(|i| !panels.contains(i));
        }
        out.extend(rows(&trailing, blocks, size, &relations));
        by_local(&mut notes, blocks, size);
        out.extend(notes);
        regions.push(out);
    }
    regions
}
