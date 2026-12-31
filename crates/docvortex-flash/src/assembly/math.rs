//! 处理散落在正文附近的小型行内数学片段，并在最终组装前复核独立公式的边界。
use super::{merge::*, *};
/// 合并后将较窄成员标记为行内数学区域，整组均较宽时保留每个成员框。
fn recovered(blocks: &[Assembled], ids: &[usize]) -> Assembled {
    let mut v = group(blocks, ids, false);
    let boxes = ids.iter().map(|&i| blocks[i].bbox()).collect::<Vec<_>>();
    let max = boxes
        .iter()
        .copied()
        .map(width)
        .fold(f64::NEG_INFINITY, f64::max);
    let narrow = boxes
        .iter()
        .copied()
        .filter(|&b| max <= 0. || width(b) <= 0.25 * max)
        .collect::<Vec<_>>();
    v.value[MATH] = json!(true);
    v.value["_inline_math_regions"]
        .as_array_mut()
        .unwrap()
        .extend(
            if narrow.is_empty() { boxes } else { narrow }
                .into_iter()
                .map(|b| json!(b)),
        );
    v
}
/// 宽正文行附近必须同时出现至少两个窄片段才建立宿主关系。
fn hosted(blocks: Vec<Assembled>, size: Size) -> Vec<Assembled> {
    let mut changes = Merges::default();
    for (i, p) in blocks.iter().enumerate() {
        if changes.used.contains(&i)
            || p.kind() != "text"
            || p.value["_single_run_row_id"].is_null() && p.count() > 2
            || width(p.bbox()) < 0.35 * p.page_width(size)
            || p.array("_line_heights").is_empty()
        {
            continue;
        }
        let a = p.bbox();
        let h = p.em(0.);
        let mut ids = vec![i];
        for (j, q) in blocks.iter().enumerate() {
            if i == j
                || changes.used.contains(&j)
                || q.kind() != "text"
                || p.direction() != q.direction()
                || q.count() != 1
            {
                continue;
            }
            let b = q.bbox();
            if width(b) <= 0.25 * width(a)
                && geo::axis_overlap(a, b, 0, true) > 0.
                && vertical(a, b) <= 0.75 * h
                && depth(geo::union_pair(a, b)) <= 3.5 * h
            {
                ids.push(j);
            }
        }
        if ids.len() >= 3 {
            changes.insert(&ids, recovered(&blocks, &ids));
        }
    }
    changes.finish(blocks)
}
/// 没有宿主的窄片段按双轴近邻分群，并要求多字体和至少两条有宽度的行。
fn hostless(blocks: Vec<Assembled>, size: Size) -> Vec<Assembled> {
    let mut angles = BTreeMap::<i32, BTreeSet<usize>>::new();
    for (i, b) in blocks.iter().enumerate() {
        if b.kind() == "text" && b.count() == 1 && width(b.bbox()) <= 0.25 * b.page_width(size) {
            angles.entry(b.direction()).or_default().insert(i);
        }
    }
    let mut changes = Merges::default();
    for mut candidates in angles.into_values() {
        while let Some(i) = candidates.pop_first() {
            let w = blocks[i].page_width(size);
            let mut ids = vec![i];
            let mut k = 0;
            while k < ids.len() {
                let p = &blocks[ids[k]];
                let a = p.bbox();
                let ph = p.em(depth(a));
                candidates.retain(|&j| {
                    let q = &blocks[j];
                    let b = q.bbox();
                    let h = ph.max(q.em(depth(b)));
                    if vertical(a, b) <= 0.75 * h && a[0].max(b[0]) - a[2].min(b[2]) <= 1.5 * h {
                        ids.push(j);
                        false
                    } else {
                        true
                    }
                });
                k += 1;
            }
            if ids.len() < 4 {
                continue;
            }
            ids.sort_unstable();
            let all = ids.iter().map(|&j| &blocks[j]);
            let heights = all.clone().flat_map(Assembled::heights).collect::<Vec<_>>();
            if heights.is_empty() {
                continue;
            }
            let h = median(heights);
            let b = union(all.clone().map(Assembled::bbox)).unwrap();
            if !(0.25 * w..=0.5 * w).contains(&width(b))
                || depth(b) > 3.5 * h
                || all
                    .clone()
                    .filter(|v| width(v.bbox()) >= 3.5 * h)
                    .nth(1)
                    .is_none()
            {
                continue;
            }
            let mut fonts = all.flat_map(|v| v.array("_font_signatures"));
            if let Some(first) = fonts.next()
                && fonts.any(|f| f != first)
            {
                changes.insert(&ids, recovered(&blocks, &ids));
            }
        }
    }
    changes.finish(blocks)
}
/// 极窄的孤立片段只能归给一个几何范围和字号同时匹配的正文。
fn residual(blocks: Vec<Assembled>, size: Size) -> Vec<Assembled> {
    let mut changes = Merges::default();
    for (i, p) in blocks.iter().enumerate() {
        let w = p.page_width(size);
        if p.kind() != "text" || p.count() != 1 || width(p.bbox()) > 0.05 * w {
            continue;
        }
        let a = p.bbox();
        let ph = p.em(depth(a));
        let mut hosts = blocks.iter().enumerate().filter(|&(j, q)| {
            if i == j
                || changes.used.contains(&j)
                || q.kind() != "text"
                || q.direction() != p.direction()
            {
                return false;
            }
            let b = q.bbox();
            if width(b) < 0.3 * w || a[0] < b[0] || a[2] > b[2] {
                return false;
            }
            let qh = q.em(depth(b));
            let h = ph.max(qh).max(0.1);
            (geo::axis_overlap(a, b, 1, false) >= 0.35 * ph.min(qh) || vertical(a, b) <= 0.5 * h)
                && depth(geo::union_pair(a, b)) <= 3. * h
        });
        if let Some((j, _)) = hosts.next()
            && hosts.next().is_none()
        {
            changes.insert(&[i, j], recovered(&blocks, &[i, j]));
        }
    }
    changes.finish(blocks)
}

/// 检查本栏相邻正文的填充度、净空和中间障碍。
fn chain_edge(blocks: &[Assembled], i: usize, j: usize, size: Size) -> bool {
    let (p, q) = (&blocks[i], &blocks[j]);
    let h = p.pair_height(q).unwrap();
    if !p.same_lane(q, h) || p.font_conflict(q) {
        return false;
    }
    let w = p
        .compatible_width(q, h)
        .unwrap_or_else(|| p.page_width(size));
    let (a, b) = (
        union(p.local_rows()).unwrap(),
        union(q.local_rows()).unwrap(),
    );
    width(a).min(width(b)) >= 0.8 * w
        && (a[0] - b[0]).abs() <= 0.75 * h
        && (b[1] - a[3]).abs() <= 0.75 * h
        && !skips(blocks, i, j, h)
}
/// 同栏内含多个已恢复公式的长正文链最多允许二十四个行高。
fn chains(blocks: Vec<Assembled>, size: Size) -> Vec<Assembled> {
    if blocks.iter().filter(|p| p.flag(MATH)).nth(1).is_none() {
        return blocks;
    }
    let mut ids = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            (b.kind() == "text"
                && b.value["_lane_is_span"].is_boolean()
                && b.count() > 0
                && b.heights().next().is_some())
            .then_some(i)
        })
        .collect::<Vec<_>>();
    let key = |i: usize| (blocks[i].direction(), blocks[i].key());
    ids.sort_by(|&i, &j| key(i).partial_cmp(&key(j)).unwrap());
    let mut lanes = Vec::<Vec<usize>>::new();
    for i in ids {
        let p = &blocks[i];
        if let Some(lane) = lanes.iter_mut().find(|v| {
            let q = &blocks[v[0]];
            p.direction() == q.direction() && p.same_lane(q, p.pair_height(q).unwrap())
        }) {
            lane.push(i)
        } else {
            lanes.push(vec![i])
        }
    }
    let mut changes = Merges::default();
    for lane in lanes {
        for chain in lane.chunk_by(|&i, &j| chain_edge(&blocks, i, j, size)) {
            if chain.len() < 3
                || chain
                    .iter()
                    .filter(|&&i| blocks[i].flag(MATH))
                    .nth(1)
                    .is_none()
            {
                continue;
            }
            let h = median(chain.iter().flat_map(|&i| blocks[i].heights()).collect());
            let bounds = union(chain.iter().flat_map(|&i| blocks[i].local_rows())).unwrap();
            if depth(bounds) <= 24. * h {
                let mut v = group(&blocks, chain, false);
                v.value[MATH] = json!(true);
                changes.insert(chain, v);
            }
        }
    }
    changes.finish(blocks)
}
/// 公式上下文可吸收距离合适的同栏行，不能越过句末或已编号的段首。
fn nearby(p: &Assembled, q: &Assembled, leads: &[(Box4, Box4)]) -> bool {
    if p.direction() != q.direction() {
        return false;
    }
    let Some(h) = p.pair_height(q) else {
        return false;
    };
    if !p.same_lane(q, h) {
        return false;
    }
    let local = |v: &Assembled| union(v.local_rows().filter(|&b| geo::nonempty(b)));
    let (Some(a), Some(b)) = (local(p), local(q)) else {
        return false;
    };
    if vertical(a, b) > 1.5 * h {
        return false;
    }
    let delta = cy(a) - cy(b);
    if delta.abs() > 0.35 * h {
        let (upper, lower) = if delta > 0. { (q, p) } else { (p, q) };
        if lower.flag("_hard_break_before")
            || re!(r#"[.!?:。！？：][\])}）】》”’'"]*$"#).is_match(upper.text().trim_end())
        {
            return false;
        }
    }
    q.angle() != 0
        || !leads.iter().any(|&(bbox, lead)| {
            a[1].min(b[1]) < lead[1]
                && lead[1] <= a[1].max(b[1])
                && geo::axis_overlap(a, bbox, 0, true) > 0.
                && geo::axis_overlap(b, bbox, 0, true) > 0.
        })
}
/// 宽行重复出现时用它们的左右边界约束窄公式冒出的水平干扰。
fn body_bounds(v: &mut Assembled, size: Size) {
    let rows = v.local_rows().collect::<Vec<_>>();
    let max = rows
        .iter()
        .copied()
        .map(width)
        .fold(f64::NEG_INFINITY, f64::max);
    let body = rows.iter().copied().filter(|&r| width(r) >= 0.75 * max);
    if body.clone().nth(1).is_none() {
        return;
    }
    let b = union(body).unwrap();
    let a = union(rows).unwrap();
    v.value["bbox"] = json!(geo::inverse([b[0], a[1], b[2], a[3]], size, v.direction()));
}
/// 从具有公式上下文的正文开始，逐次尝试扩展，整组不得包入已有的独立公式。
fn context(blocks: Vec<Assembled>, size: Size, equations: &[Box4]) -> Vec<Assembled> {
    let mut changes = Merges::default();
    let leads = blocks
        .iter()
        .filter_map(|b| {
            b.members
                .first()
                .filter(|l| l.numbered_run_in_lead && b.angle() == 0)
                .map(|l| (b.bbox(), l.bbox))
        })
        .collect::<Vec<_>>();
    for (i, p) in blocks.iter().enumerate() {
        if p.kind() != "text" || !p.flag(CONTEXT) || changes.used.contains(&i) {
            continue;
        }
        let mut ids = BTreeSet::from([i]);
        let mut bbox = p.bbox();
        while let Some((j, next)) = blocks.iter().enumerate().find_map(|(j, q)| {
            if ids.contains(&j)
                || changes.used.contains(&j)
                || q.kind() != "text"
                || !ids.iter().any(|&k| nearby(q, &blocks[k], &leads))
            {
                return None;
            }
            let b = geo::union_pair(bbox, q.bbox());
            (!equations.iter().any(|&e| geo::overlap(e, b, false) >= 0.99)).then_some((j, b))
        }) {
            ids.insert(j);
            bbox = next;
        }
        if ids.len() > 1 {
            let ids = ids.into_iter().collect::<Vec<_>>();
            let mut v = group(&blocks, &ids, false);
            body_bounds(&mut v, size);
            changes.insert(&ids, v);
        }
    }
    changes.finish(blocks)
}
/// 各阶段只消费上一轮输出，确保新恢复的行内公式在下一轮使用同一组几何证据。
pub(super) fn fragments(blocks: Vec<Assembled>, size: Size, equations: &[Box4]) -> Vec<Assembled> {
    let blocks = hosted(blocks, size);
    let blocks = hostless(blocks, size);
    let blocks = residual(blocks, size);
    let blocks = chains(blocks, size);
    context(blocks, size, equations)
}
