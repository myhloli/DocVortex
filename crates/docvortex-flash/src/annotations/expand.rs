//! 以原始题名行、双语同编号和同一图表下的分栏延续完善已确认的注释归属。
use super::*;
/// 读取表格和位图模块分别确认的题名原行及相对位置。
fn originals(blocks: &[Assembled], parents: &[Parent]) -> Vec<(i32, Box4, usize, bool)> {
    let mut out = vec![];
    for (n, p) in parents.iter().enumerate().filter(|(_, v)| v.ids.len() == 1) {
        let v = &blocks[p.ids[0]];
        let rows = v.array("_confirmed_table_caption_rows");
        let rows = if rows.is_empty() {
            v.array("_confirmed_raster_caption_rows")
        } else {
            rows
        };
        for row in rows {
            if let Some(b) = assembly::bounds(&row[0]) {
                out.push((v.direction(), b, n, row[1] == true));
            }
        }
    }
    out
}
/// 唯一有源的题名和修复图带优先归属，但不得推翻数值网格与曲线图的明确区分。
pub(super) fn confirmed_relations(
    blocks: &mut [Assembled],
    size: Size,
    parents: &[Parent],
    kinds: &Kinds,
    relations: &mut Relations,
) {
    let rows = originals(blocks, parents);
    let images = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, p)| (p.kind() == "image").then_some(i))
        .collect::<Vec<_>>();
    for (&i, &kind) in kinds {
        let v = &blocks[i];
        let mut parent = v.value["_annotation_band_parent"]
            .as_u64()
            .and_then(|k| images.get(k as usize))
            .and_then(|&j| parents.iter().position(|p| p.ids == [j]));
        let mut dir = None;
        if !rows.is_empty() && kind == Caption {
            let angle = v.direction();
            let first = v.first_local(size, angle);
            let matches = rows
                .iter()
                .filter_map(|&(a, b, k, above)| {
                    (a == angle && confirmed(b, first)).then_some((k, above))
                })
                .collect::<BTreeSet<_>>();
            if matches.len() == 1 {
                let &(k, above) = matches.first().unwrap();
                parent = Some(k);
                dir = Some(if above { Above } else { Below });
                blocks[i].value["_native_annotation_parent_bbox"] =
                    json!(blocks[parents[k].ids[0]].bbox());
            }
        }
        let Some(k) = parent else { continue };
        if kind == Caption
            && parents[k].numeric
            && relations
                .get(&i)
                .is_some_and(|r| !parents[r.parent].numeric)
            && chart(&blocks[i])
        {
            continue;
        }
        let d = dir.unwrap_or_else(|| {
            if blocks[i].bbox()[3] <= blocks[parents[k].ids[0]].bbox()[1] {
                Above
            } else {
                Below
            }
        });
        relations.insert(i, Relation::certain(k, d, 0.));
    }
}
/// 题名编号在中英文表示之间只做兼容规范化，不改变显示文本。
fn number(p: &Assembled) -> Option<String> {
    label(p.text())
}
/// 以最接近的同编号题名传递归属；本轮新增项不再次作为锚点。
pub(super) fn bilingual(
    blocks: &[Assembled],
    size: Size,
    kinds: &Kinds,
    assignments: &mut Relations,
) {
    let mut extra = Relations::new();
    for (&i, &kind) in kinds {
        if kind != Caption || assignments.contains_key(&i) {
            continue;
        }
        let v = &blocks[i];
        let angle = v.direction();
        let (Some(id), Some(a)) = (number(v), local(v, size, angle)) else {
            continue;
        };
        let h = line_height(v, size);
        let best = assignments
            .keys()
            .filter_map(|&j| {
                let p = &blocks[j];
                if kinds[&j] != Caption || p.direction() != angle || number(p).as_ref() != Some(&id)
                {
                    return None;
                }
                let b = local(p, size, angle)?;
                let g = vertical(a, b);
                (g <= 1.5 * h.max(line_height(p, size)) && geo::axis_overlap(a, b, 0, true) >= 0.35)
                    .then_some((g, j))
            })
            .min_by(|x, y| x.partial_cmp(y).unwrap());
        if let Some((_, j)) = best {
            extra.insert(i, assignments[&j]);
        }
    }
    assignments.extend(extra);
}
/// 正常栏区间互不重叠时才允许跨栏图注的同行排序。
pub(super) fn distinct(a: &Assembled, b: &Assembled) -> bool {
    a.interval()
        .zip(b.interval())
        .is_some_and(|([x, y], [u, v])| y <= u || v <= x)
}
/// 仅将双向唯一、同一父对象、同一侧和字形匹配的另一栏文字作为题名伴随行。
pub(super) fn across(
    blocks: &[Assembled],
    size: Size,
    parents: &[Parent],
    kinds: &mut Kinds,
    assignments: &mut Relations,
) {
    let mut proposals = IndexMap::<usize, Vec<Relation>>::new();
    for (&i, &r) in assignments.iter() {
        if kinds[&i] != Caption || !matches!(r.dir, Above | Below) {
            continue;
        }
        let p = &blocks[i];
        let angle = parents[r.parent].angle;
        let Some(a) = p.first_local(size, angle) else {
            continue;
        };
        let ph = line_height(p, size);
        let mut matches = blocks.iter().enumerate().filter_map(|(j, q)| {
            if kinds.contains_key(&j)
                || q.kind() != "text"
                || q.direction() != angle
                || !distinct(p, q)
                || !p
                    .array("_font_signatures")
                    .iter()
                    .any(|f| q.array("_font_signatures").contains(f))
            {
                return None;
            }
            let qh = line_height(q, size);
            if !(0.85..=1.15).contains(&(qh / ph))
                || (a[1] - q.first_local(size, angle)?[1]).abs() > 0.25 * ((ph + qh) / 2.)
            {
                return None;
            }
            let candidate = relations::choose(j, Caption, blocks, size, parents, kinds)?;
            (candidate.dir == r.dir && parents[candidate.parent].ids == parents[r.parent].ids)
                .then_some((j, candidate))
        });
        if let Some((j, v)) = matches.next()
            && matches.next().is_none()
        {
            proposals.entry(j).or_default().push(v);
        }
    }
    for (j, v) in proposals {
        if let [r] = v[..] {
            kinds.insert(j, Caption);
            assignments.insert(j, r);
        }
    }
}
