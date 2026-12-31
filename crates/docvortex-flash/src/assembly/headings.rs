//! 在块级恢复同一个结构标题、页边横排碎片和首页作者栏。
use super::{merge::*, *};
/// 标题之间先检查显式章节所属带，再用真实墨迹排除宽松字体框的假重叠。
fn same_title(p: &Assembled, q: &Assembled) -> bool {
    let (last, first) = (p.members.last(), q.members.first());
    if q.kind() == "paragraph_title"
        && first.is_some_and(|l| {
            l.explicit_section_title
                && l.title_band_id.is_some()
                && last.is_none_or(|r| r.title_band_id != l.title_band_id)
        })
    {
        return false;
    }
    let band = last.zip(first).is_some_and(|(x, y)| {
        x.structural_title
            && y.structural_title
            && y.title_band_id.is_some()
            && x.title_band_id == y.title_band_id
    });
    let (a, b) = (p.bbox(), q.bbox());
    let h = p.em(depth(a)).max(q.em(depth(b)));
    let mut g = b[1] - a[3];
    if g < -0.2 * h
        && p.flag("_output_bbox_repaired")
        && q.flag("_output_bbox_repaired")
        && let Some(x) = p.array("_local_output_line_bboxes").last().and_then(bounds)
        && let Some(y) = q
            .array("_local_output_line_bboxes")
            .first()
            .and_then(bounds)
    {
        g = y[1] - x[3];
    }
    g >= -0.2 * h
        && g <= if band { h } else { 0.4 * h }
        && geo::axis_overlap(a, b, 0, true) >= 0.2
        && (!p.font_conflict(q) || band)
}
/// 按物理上缘和左缘排序，保留相等位置的输入顺序。
fn sort(ids: &mut [usize], blocks: &[Assembled]) {
    let key = |i: usize| {
        let b = blocks[i].bbox();
        [b[1], b[0]]
    };
    ids.sort_by(|&i, &j| key(i).partial_cmp(&key(j)).unwrap());
}
/// 标题、页边栏和首页作者栏目采用阅读序首块的插入位置。
fn replace(changes: &mut Merges, blocks: &[Assembled], ids: &[usize], spaces: bool) {
    if ids.len() > 1 {
        changes.used.extend(ids.iter().copied());
        changes
            .replacements
            .insert(ids[0], group(blocks, ids, spaces));
    }
}
/// 主标题与段落标题独立分组。
pub(crate) fn titles(blocks: Vec<Assembled>) -> Vec<Assembled> {
    let mut changes = Merges::default();
    for kind in ["doc_title", "paragraph_title"] {
        let mut ids = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| (b.kind() == kind).then_some(i))
            .collect::<Vec<_>>();
        sort(&mut ids, &blocks);
        for chain in ids.chunk_by(|&i, &j| same_title(&blocks[i], &blocks[j])) {
            replace(&mut changes, &blocks, chain, false);
        }
    }
    changes.finish(blocks)
}
/// 页眉只收回窄字符，页脚同一视觉行可接回多个较宽的片段。
pub(crate) fn headers(blocks: Vec<Assembled>) -> Vec<Assembled> {
    let mut rows = BTreeMap::<(i32, i64), Vec<usize>>::new();
    let h = |b: &Assembled| b.em(depth(b.bbox()).max(0.1));
    for (i, b) in blocks.iter().enumerate() {
        if let Some(id) = b.value["_single_run_row_id"].as_i64()
            && (b.kind() == "footer" || b.kind() == "header" && width(b.bbox()) <= 1.25 * h(b))
        {
            rows.entry((b.direction(), id)).or_default().push(i);
        }
    }
    let mut changes = Merges::default();
    for mut ids in rows.into_values() {
        ids.sort_by(|&i, &j| blocks[i].bbox()[0].total_cmp(&blocks[j].bbox()[0]));
        for chain in ids.chunk_by(|&i, &j| {
            let (p, q) = (&blocks[i], &blocks[j]);
            let (a, b) = (p.bbox(), q.bbox());
            b[0] - a[2] <= 4. * h(p).max(h(q)) && geo::axis_overlap(a, b, 1, true) >= 0.5
        }) {
            replace(&mut changes, &blocks, chain, true);
        }
    }
    changes.finish(blocks)
}
/// 首页标题下需有多排稳定的四栏锚点，各栏至少三条才合并。
pub(crate) fn columns(blocks: Vec<Assembled>, [w, h]: Size, index: usize) -> Vec<Assembled> {
    if index != 0 || w <= 0. || h <= 0. {
        return blocks;
    }
    let Some(bottom) = blocks
        .iter()
        .filter(|b| b.kind() == "doc_title")
        .map(|b| b.bbox()[3])
        .reduce(f64::max)
    else {
        return blocks;
    };
    let ids = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let b = p.bbox();
            (p.kind() == "text"
                && bottom < b[1]
                && b[3] <= (0.4 * h).min(bottom + 0.22 * h)
                && width(b) <= 0.32 * w
                && depth(b) <= 0.035 * h)
                .then_some(i)
        })
        .collect::<Vec<_>>();
    if ids.len() < 9 {
        return blocks;
    }
    let em = median(ids.iter().map(|&i| depth(blocks[i].bbox())).collect());
    let mut order = ids.clone();
    let key = |i: usize| {
        let b = blocks[i].bbox();
        [cy(b), b[0]]
    };
    order.sort_by(|&i, &j| key(i).partial_cmp(&key(j)).unwrap());
    let center = |row: &[usize]| median(row.iter().map(|&i| cy(blocks[i].bbox())).collect());
    let mut rows = Vec::<Vec<usize>>::new();
    for i in order {
        if let Some(row) = rows
            .iter_mut()
            .find(|r| (cy(blocks[i].bbox()) - center(r)).abs() <= 0.6 * em)
        {
            row.push(i)
        } else {
            rows.push(vec![i])
        }
    }
    rows.retain(|row| {
        (3..=6).contains(&row.len())
            && width(union(row.iter().map(|&i| blocks[i].bbox())).unwrap()) >= 0.55 * w
    });
    if rows.len() < 2 {
        return blocks;
    }
    let anchor = rows
        .iter()
        .min_by(|a, b| {
            b.len()
                .cmp(&a.len())
                .then_with(|| center(a).total_cmp(&center(b)))
        })
        .unwrap();
    if anchor.len() != 4 {
        return blocks;
    }
    let mut centers = anchor
        .iter()
        .map(|&i| cx(blocks[i].bbox()))
        .collect::<Vec<_>>();
    centers.sort_by(f64::total_cmp);
    let band = union(rows.iter().flatten().map(|&i| blocks[i].bbox())).unwrap();
    let mut cols: [Vec<usize>; 4] = Default::default();
    for i in ids {
        let b = blocks[i].bbox();
        if (band[1] - em..=band[3] + em).contains(&cy(b)) {
            let n = centers
                .windows(2)
                .filter(|r| cx(b) > 0.5 * (r[0] + r[1]))
                .count();
            cols[n].push(i);
        }
    }
    if cols.iter().any(|c| c.len() < 3) {
        return blocks;
    }
    let mut changes = Merges::default();
    for mut ids in cols {
        sort(&mut ids, &blocks);
        replace(&mut changes, &blocks, &ids, false);
    }
    changes.finish(blocks)
}
/// 相同左缘出现两次以上紧凑标题与正文组合时，恢复为普通文本组件。
pub(crate) fn repeated(blocks: Vec<Assembled>, size: Size) -> Vec<Assembled> {
    let mut pairs = vec![];
    for (i, p) in blocks.iter().enumerate() {
        if p.kind() != "paragraph_title" || p.count() < 2 || p.array("_font_signatures").is_empty()
        {
            continue;
        }
        let h = p.em(0.);
        let w = p.page_width(size);
        let a = p.bbox();
        if h <= 0. || width(a) > 0.55 * w {
            continue;
        }
        let best = blocks
            .iter()
            .enumerate()
            .filter_map(|(j, q)| {
                if q.kind() != "text" || p.direction() != q.direction() || !p.font_conflict(q) {
                    return None;
                }
                let b = q.bbox();
                let gap = b[1] - a[3];
                (width(b) <= 0.6 * w
                    && (-0.25 * h..=0.6 * h).contains(&gap)
                    && (b[0] - a[0]).abs() <= 0.75 * h)
                    .then_some((gap.max(0.), j))
            })
            .min_by(|a, b| a.partial_cmp(b).unwrap());
        if let Some((_, j)) = best {
            pairs.push((i, j, h));
        }
    }
    let mut changes = Merges::default();
    for &(i, j, h) in &pairs {
        if changes.used.contains(&i) || changes.used.contains(&j) {
            continue;
        }
        if pairs
            .iter()
            .filter(|&&(k, _, v)| {
                (blocks[i].bbox()[0] - blocks[k].bbox()[0]).abs() <= h.max(v)
                    && (0.75..=1.25).contains(&(v / h))
            })
            .nth(1)
            .is_some()
        {
            let mut block = group(&blocks, &[i, j], false);
            block.value["type"] = json!("text");
            changes.insert(&[i, j], block);
        }
    }
    changes.finish(blocks)
}
