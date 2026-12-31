//! 水平几何修复。先用同一字体段的可靠步长，再尝试只影响布局的相邻标点。
use super::*;
use docvortex_core::geometry_runs::Run as Stats;
/// 基线距离不得大于较大字形高度的四分之一。
fn aligned(a: &Sample, b: &Sample) -> bool {
    (a.origin[1] - b.origin[1]).abs() <= (0.25 * height(a.tight).max(height(b.tight))).max(0.5)
}
/// 返回同基线的下一个正步长样本。稀疏符号允许文字类别发生改变。
fn next<'a>(x: &'a Layout, i: usize, line: &[usize], style: bool) -> Option<&'a Sample> {
    let a = &x.p.samples[i];
    line.iter().find_map(|&j| {
        let b = &x.p.samples[j];
        (b.position > a.position
            && (a.run == b.run || style && x.run(i).same(x.run(j)))
            && aligned(a, b)
            && b.origin[0] - a.origin[0] > 0.1)
            .then_some(b)
    })
}
/// 保留原紧框和纵向范围，按基线原点及可靠步长修复左右边界。
fn bounds(
    x: &Layout,
    i: usize,
    donor: &Stats,
    next: Option<&Sample>,
    borrowed: bool,
) -> Option<CharRepair> {
    let a = &x.p.samples[i];
    let f = &x.frames[i];
    let size = x.sizes[f.page];
    let advance = if let Some(b) = next.filter(|_| !borrowed) {
        b.origin[0] - a.origin[0]
    } else {
        donor.median_advance?
    };
    if advance <= 0. {
        return None;
    }
    let bearing = if borrowed {
        a.tight[0] - a.origin[0]
    } else {
        donor.median_bearing
    };
    let left = a.tight[0].min(a.origin[0] + bearing);
    let mut right = a.tight[2].max(a.origin[0] + advance);
    if let Some(b) = next {
        right = right.min(a.tight[2].max(b.origin[0]))
    }
    if right <= left {
        return None;
    }
    let layout = geo::clip(
        Some(geo::inverse(
            [left, a.source[1], right, a.source[3]],
            size,
            f.line.angle,
        )),
        size,
    )?;
    Some(CharRepair {
        source_bbox: f.source,
        tight_bbox: f.tight,
        origin: f.origin,
        layout_bbox: layout,
        advance: Some(advance),
        em_height: a.size.max(height(a.tight)),
        x_state: "abnormal",
        y_state: "healthy",
        confidence: (donor.ratios.len() as f64 / 30.).min(1.),
    })
}
/// 只在夸大的末字覆盖列缝或主导最右边界时，标点才借用相邻文字的步长。
fn affects(x: &Layout, i: usize, line: &[usize], donor: &Stats) -> bool {
    let Some(step) = donor.median_advance.filter(|&v| v > 0.) else {
        return false;
    };
    let a = &x.p.samples[i];
    let f = &x.frames[i];
    let w = step.max(width(a.tight).max(0.1));
    let right = a.tight[2].max(a.origin[0] + step);
    let page = x.sizes[f.page][usize::from(matches!(f.line.angle, 90 | 270))];
    if width(a.source) <= 1.35 * w || a.source[2] - right < (2. * w).max(0.01 * page) {
        return false;
    }
    let peers = line
        .iter()
        .map(|&j| &x.p.samples[j])
        .filter(|b| b.position != a.position && aligned(a, b));
    if let Some(b) = peers
        .clone()
        .filter(|b| b.position > a.position)
        .min_by_key(|b| b.position)
    {
        let typical = median(
            std::iter::once(a)
                .chain(peers)
                .map(|v| width(v.tight).max(0.1))
                .collect(),
        );
        b.tight[0] - right >= 15_f64.max(3. * typical).max(0.02 * page)
            && a.source[2] >= b.origin[0]
    } else {
        (a.source[2] - peers.map(|b| b.source[2]).fold(a.source[2], f64::max)).abs() <= 0.25
    }
}
/// 原行框与明确的源字并集相符，才可用修复后的字框重算该行的横向范围。
fn row(x: &Layout, plan: &mut Plan, ids: &[usize]) {
    let k = ids[0];
    let f = &x.frames[k];
    let size = x.sizes[f.page];
    let mut count = 0;
    let mut confidence = 1_f64;
    let local = f.line.local(size);
    let explicit = union(ids.iter().map(|&i| x.p.samples[i].source)).unwrap();
    if (explicit[0] - local[0]).abs() > 0.25 || (explicit[2] - local[2]).abs() > 0.25 {
        return;
    }
    let b = union(ids.iter().map(|&i| {
        let frame = &x.frames[i];
        let b = if let Some(c) = plan.chars.get(&x.address(i)) {
            count += 1;
            confidence = confidence.min(c.confidence);
            c.layout_bbox
        } else {
            frame.source
        };
        geo::rotate(b, size, f.line.angle)
    }))
    .unwrap();
    if count == 0 {
        return;
    }
    let Some(layout) = geo::clip(
        Some(geo::inverse(
            [b[0], local[1], b[2], local[3]],
            size,
            f.line.angle,
        )),
        size,
    ) else {
        return;
    };
    plan.lines.insert(
        x.key(k),
        Repair {
            source_bbox: f.line.bbox,
            layout_bbox: layout,
            ink_bbox: union(ids.iter().map(|&i| x.frames[i].tight)),
            em_height: f.line.effective_height,
            state: "repair_x",
            confidence,
            repaired_char_count: count,
            ..Default::default()
        },
    );
}
/// 同一风格中优先使用强证据，其次按可靠样本数与字体键排序。
pub(super) fn repair(x: &Layout, plan: &mut Plan) {
    let mut donors =
        x.p.runs
            .iter()
            .enumerate()
            .filter(|(_, r)| (r.strong || r.sibling) && r.median_advance.is_some_and(|v| v > 0.))
            .collect::<Vec<_>>();
    donors.sort_by_key(|&(i, r)| (!r.strong, std::cmp::Reverse(r.ratios.len()), &x.keys[i]));
    for ids in &x.p.lines {
        for &i in ids {
            let r = &x.p.runs[x.p.samples[i].run];
            if (r.strong || r.sibling)
                && let Some(c) = bounds(x, i, r, next(x, i, ids, false), false)
            {
                plan.chars.insert(x.address(i), c);
            }
        }
        for &i in ids {
            let a = &x.p.samples[i];
            let key = x.address(i);
            if plan.chars.contains_key(&key) || x.p.runs[a.run].ratios.len() >= 10 {
                continue;
            }
            let Some(&(_, donor)) = donors.iter().find(|(k, _)| x.keys[*k].same(x.run(i))) else {
                continue;
            };
            let adjacent = ids.iter().any(|&j| {
                let b = &x.p.samples[j];
                b.position.abs_diff(a.position) == 1
                    && x.run(i).same(x.run(j))
                    && aligned(a, b)
                    && plan.chars.contains_key(&x.address(j))
            });
            if adjacent
                && affects(x, i, ids, donor)
                && let Some(c) = bounds(x, i, donor, next(x, i, ids, true), true)
            {
                plan.chars.insert(key, c);
            }
        }
    }
    for ids in &x.p.lines {
        row(x, plan, ids)
    }
}
