//! 单页极端字体度量异常只有在同字体族、同字号、同方向的多行对照下才提前修复。
use super::*;
struct Row<'a> {
    ids: &'a [usize],
    members: Vec<usize>,
    h: f64,
    base: f64,
}
/// 利用同页健康长行的比例恢复纵向布局框，同时保留已有的水平修复。
fn update(x: &Layout, p: &mut Plan, row: &Row, ascent: f64, descent: f64) {
    let first = row.members[0];
    let key = x.key(first);
    let f = &x.frames[first];
    let l = f.line;
    let size = x.sizes[f.page];
    let Some(ink) = union(row.ids.iter().map(|&i| x.frames[i].tight)) else {
        return;
    };
    let local_ink = geo::rotate(ink, size, l.angle);
    let source = l.local(size);
    let top = local_ink[1].min(row.base - ascent * row.h);
    let bottom = local_ink[3].max(row.base + descent * row.h);
    let Some(layout) = geo::clip(
        Some(geo::inverse(
            [source[0], top, source[2], bottom],
            size,
            l.angle,
        )),
        size,
    ) else {
        return;
    };
    let scale = row.h * (ascent + descent);
    let state = if p
        .lines
        .get(&key)
        .is_some_and(|r| matches!(r.state, "repair_x" | "repair_xy"))
    {
        "repair_xy"
    } else {
        "trim_y"
    };
    p.lines.insert(
        key,
        Repair {
            source_bbox: l.source_bbox.unwrap_or(l.bbox),
            layout_bbox: layout,
            ink_bbox: Some(ink),
            baseline: Some(row.base),
            em_height: scale,
            state,
            confidence: 1.,
            run_key: x.run(first).value(),
            ..Default::default()
        },
    );
    p.scales.insert(key, scale);
    p.local.insert(key);
    for &i in row.ids {
        let a = &x.p.samples[i];
        let f = &x.frames[i];
        if height(a.source) < 4. * row.h {
            continue;
        }
        let addr = x.address(i);
        let old = p.chars.get(&addr);
        let b = geo::rotate(old.map_or(f.source, |c| c.layout_bbox), size, l.angle);
        let delta = a.origin[1] - row.base;
        let Some(layout) = geo::clip(
            Some(geo::inverse(
                [
                    b[0],
                    (top + delta).min(a.tight[1]),
                    b[2],
                    (bottom + delta).max(a.tight[3]),
                ],
                size,
                l.angle,
            )),
            size,
        ) else {
            continue;
        };
        p.chars.insert(
            addr,
            CharRepair {
                source_bbox: f.source,
                tight_bbox: f.tight,
                origin: f.origin,
                layout_bbox: layout,
                advance: old.and_then(|c| c.advance),
                em_height: scale,
                x_state: old.map_or("healthy", |c| c.x_state),
                y_state: "abnormal",
                confidence: 1.,
            },
        );
    }
}
/// 同字号的粗体、斜体和常规变体共享局部字体度量证据。
pub(super) fn repair(x: &Layout, p: &mut Plan) {
    static END: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:semibold|demibold|regular|regu|bold|light|medium|italic|ital|oblique)+$")
            .unwrap()
    });
    let families = x
        .keys
        .iter()
        .map(|r| END.replace(&r.0, ""))
        .collect::<Vec<_>>();
    let mut groups = HashMap::<_, Vec<Row>>::new();
    let a = &x.p.samples;
    for ids in &x.p.lines {
        let anchors = ids
            .iter()
            .copied()
            .filter(|&i| a[i].anchor)
            .collect::<Vec<_>>();
        if anchors.len() < 4 {
            continue;
        }
        let k = dominant(x, &anchors);
        let r = &x.keys[k];
        let members = anchors
            .iter()
            .copied()
            .filter(|&i| {
                families[a[i].run] == families[k] && x.run(i).1 == r.1 && x.run(i).4 == r.4
            })
            .collect::<Vec<_>>();
        if (members.len() as f64) < 0.8 * anchors.len() as f64 {
            continue;
        }
        let h = quantile(members.iter().map(|&i| height(a[i].tight)).collect(), 0.75);
        let base = median(members.iter().map(|&i| a[i].origin[1]).collect());
        if h <= 0.
            || (members
                .iter()
                .filter(|&&i| (a[i].origin[1] - base).abs() <= 0.2 * h)
                .count() as f64)
                < 0.85 * members.len() as f64
        {
            continue;
        }
        groups
            .entry((x.frames[ids[0]].page, &families[k], r.1, r.4))
            .or_default()
            .push(Row {
                ids,
                members,
                h,
                base,
            });
    }
    for group in groups.values() {
        let bad = group
            .iter()
            .filter(|r| {
                x.frames[r.members[0]].line.effective_height >= 4. * r.h
                    && median(r.members.iter().map(|&i| a[i].size).collect()) <= 0.3 * r.h
            })
            .collect::<Vec<_>>();
        if bad.len() < 6 || (bad.len() as f64) < 0.6 * group.len() as f64 {
            continue;
        }
        let donors = group
            .iter()
            .filter(|r| {
                r.members.len() >= 12
                    && (1.2..=2.5).contains(&(x.frames[r.members[0]].line.effective_height / r.h))
            })
            .collect::<Vec<_>>();
        if donors.is_empty() {
            continue;
        }
        let ascent = median(
            donors
                .iter()
                .map(|r| (r.base - a[r.members[0]].source[1]) / r.h)
                .collect(),
        );
        let descent = median(
            donors
                .iter()
                .map(|r| (a[r.members[0]].source[3] - r.base) / r.h)
                .collect(),
        );
        if ascent <= 0. || descent < 0. || !(1.2..=2.5).contains(&(ascent + descent)) {
            continue;
        }
        for r in bad {
            update(x, p, r, ascent, descent)
        }
    }
}
