//! 只合并同一表格下方、同栏且满足悬挂缩进的连续脚注。
use super::*;
/// 从脚注向下查看同栏的实际物理块，遇到其他注释、图片或字体变化立即停止。
fn continuations(
    i: usize,
    p: &Parent,
    blocks: &[Assembled],
    size: Size,
    kinds: &Kinds,
    consumed: &BTreeSet<usize>,
) -> Vec<usize> {
    let anchor = &blocks[i];
    let angle = p.angle;
    let (Some(a), Some(row), Some([x, y])) = (
        local(anchor, size, angle),
        anchor.first_local(size, angle),
        anchor.declared(),
    ) else {
        return vec![];
    };
    let mut candidates = blocks
        .iter()
        .enumerate()
        .filter_map(|(j, q)| {
            if i == j || p.ids.contains(&j) || consumed.contains(&j) || q.direction() != angle {
                return None;
            }
            let b = local(q, size, angle)?;
            (cy(b) > cy(a)
                && (b[2].min(y) - b[0].max(x)).max(0.) / width(b).min(y - x).max(0.1) >= 0.5)
                .then_some((j, b))
        })
        .collect::<Vec<_>>();
    candidates.sort_by(|(_, a), (_, b)| [a[1], a[0]].partial_cmp(&[b[1], b[0]]).unwrap());
    let mut previous = anchor;
    let mut prev_box = a;
    let mut left = None::<f64>;
    let mut out = vec![];
    for (j, b) in candidates {
        let q = &blocks[j];
        if kinds.contains_key(&j)
            || q.kind() != "text"
            || q.value["_lane_is_span"] != anchor.value["_lane_is_span"]
            || previous.font_conflict(q)
        {
            break;
        }
        let (Some([u, v]), Some(first)) = (q.declared(), q.first_local(size, angle)) else {
            break;
        };
        let ph = line_height(previous, size);
        let qh = line_height(q, size);
        let h = (ph + qh) / 2.;
        let [projection, coverage, _] = relations::metrics(b, p.b, 0, h);
        if ph <= 0.
            || qh <= 0.
            || !(0.75..=1.25).contains(&(qh / ph))
            || b[1] - prev_box[3] > 1.5 * h
            || (x - u).abs() > 0.5 * h
            || (y - v).abs() > 0.5 * h
            || cy(b) < cy(p.b)
            || projection < 0.8
            || coverage < 0.65
        {
            break;
        }
        if let Some(l) = left {
            if (first[0] - l).abs() > 0.5 * h {
                break;
            }
        } else if (0.5 * h..=2. * h).contains(&(first[0] - row[0])) {
            left = Some(first[0]);
        } else {
            break;
        }
        out.push(j);
        previous = q;
        prev_box = b;
    }
    out
}
/// 按脚注出现位置依次认领续段，先保持原有索引，区域组装后一次删除。
pub(super) fn merge(
    blocks: &mut [Assembled],
    size: Size,
    parents: &[Parent],
    kinds: &Kinds,
    assignments: &Relations,
) -> BTreeSet<usize> {
    let mut consumed = BTreeSet::new();
    let mut indices = assignments.keys().copied().collect::<Vec<_>>();
    regions::by_local(&mut indices, blocks, size);
    for i in indices {
        let r = assignments[&i];
        let p = &parents[r.parent];
        let anchor = &blocks[i];
        if kinds[&i] != Footnote
            || anchor.flag("_table_annotation_complete")
            || anchor.kind() != "text"
            || !strong_note(anchor.text())
            || r.dir != Below
            || p.ids.len() != 1
            || blocks[p.ids[0]].kind() != "table"
        {
            continue;
        }
        let mut more = continuations(i, p, blocks, size, kinds, &consumed);
        if more.is_empty() {
            continue;
        }
        consumed.extend(more.iter().copied());
        more.insert(0, i);
        blocks[i] = group(blocks, &more, false);
    }
    consumed
}
