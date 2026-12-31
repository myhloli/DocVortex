//! 字形基线聚类、邻行穿插检测和纵向松框修复。证据不足的多基线行只标记，不直接切分。
use super::*;
/// 多档松框中只对最大一档做收缩，同时要求下一档存在足够成员。
pub(crate) fn offsets(samples: &[[f64; 4]], em: f64) -> Option<Size> {
    if samples.len() < 4 || em <= 0. {
        return None;
    }
    let mut values = samples
        .iter()
        .map(|&[a, d, h, f]| [(a + d) / f.max(h).max(0.1), a, d, h, f])
        .collect::<Vec<_>>();
    values.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut tiers = Vec::<Vec<[f64; 5]>>::new();
    for v in values {
        if tiers
            .last()
            .is_none_or(|group| v[0] > 1.35 * median(group.iter().map(|m| m[0]).collect()))
        {
            tiers.push(vec![])
        }
        tiers.last_mut()?.push(v);
    }
    let upper = tiers.pop()?;
    let reference = tiers.pop()?;
    if upper.len() < 2.max((0.15 * samples.len() as f64).ceil() as usize) || reference.len() < 2 {
        return None;
    }
    let loose = median(upper.iter().map(|m| m[1] + m[2]).collect());
    let font = median(upper.iter().map(|m| m[4]).filter(|&v| v > 0.).collect());
    let tight = quantile(upper.iter().map(|m| m[3]).collect(), 0.75);
    if loose <= 1.5 * font || loose <= 1.8 * tight.max(0.1) {
        return None;
    }
    Some([1, 2].map(|i| {
        median(
            reference
                .iter()
                .map(|m| m[i] / m[4].max(m[3]).max(0.1))
                .collect(),
        ) * em
    }))
}
struct Analysis<'a> {
    ids: &'a [usize],
    main: Vec<usize>,
    run: usize,
    baseline: f64,
    tight: Box4,
    source: Box4,
    coverage: f64,
    share: f64,
    split: bool,
    neighbors: Vec<usize>,
    intrusion: f64,
}
impl Analysis<'_> {
    /// 主基线和样本覆盖都达到阈值的行才参与重复风险确认。
    fn eligible(&self) -> bool {
        self.coverage >= 0.8 && self.share >= 0.8
    }
    /// 邻行墨迹被当前松框覆盖四分之一即为异常候选。
    fn candidate(&self) -> bool {
        self.intrusion >= 0.25
    }
}
/// 只分析横向非公式行，以各基线的墨迹总宽度和成员数确定主行。
fn analyze<'a>(x: &Layout, ids: &'a [usize]) -> Option<Analysis<'a>> {
    let l = x.frames[ids[0]].line;
    if l.angle != 0
        || l.formula_candidate_only
        || l.restored_inline_cluster
        || l.compact_formula_cluster
    {
        return None;
    }
    let visible = l.chars.iter().filter(|c| lines::printable(&c.text)).count();
    let a = &x.p.samples;
    let anchors = ids
        .iter()
        .copied()
        .filter(|&i| a[i].anchor)
        .collect::<Vec<_>>();
    if visible == 0 || anchors.len() < 4 {
        return None;
    }
    let tolerance =
        (0.25 * quantile(anchors.iter().map(|&i| height(a[i].tight)).collect(), 0.75)).max(0.5);
    let groups = docvortex_core::statistics::ordered_clusters(
        anchors.iter().map(|&i| a[i].origin[1]).collect(),
        tolerance,
        0.,
        false,
    )?;
    let rank = |g: &Vec<usize>| {
        (
            table::grid::sum(g.iter().map(|&j| width(a[anchors[j]].tight))),
            g.len(),
        )
    };
    let main = groups
        .iter()
        .rev()
        .max_by(|l, r| rank(l).partial_cmp(&rank(r)).unwrap())?
        .iter()
        .map(|&i| anchors[i])
        .collect::<Vec<_>>();
    let share = main.len() as f64 / anchors.len() as f64;
    let coverage = ids.len() as f64 / visible as f64;
    let split = groups
        .iter()
        .filter(|g| g.len() >= 3 && 5 * g.len() >= anchors.len())
        .count()
        >= 2;
    let baseline = median(main.iter().map(|&i| a[i].origin[1]).collect());
    let tight = union(main.iter().map(|&i| a[i].tight))?;
    let source = union(anchors.iter().map(|&i| a[i].source))?;
    Some(Analysis {
        ids,
        run: dominant(x, &main),
        main,
        baseline,
        tight,
        source,
        coverage,
        share,
        split,
        neighbors: vec![],
        intrusion: 0.,
    })
}
/// 同页寻找最近上下邻行，按当前松框侵入相邻墨迹的比例计票。
fn confirmed(x: &Layout, rows: &mut [Analysis]) -> HashSet<usize> {
    let mut pages = vec![vec![]; x.sizes.len()];
    for (i, r) in rows.iter().enumerate() {
        pages[x.frames[r.ids[0]].page].push(i)
    }
    let mut counts = HashMap::<usize, (usize, usize)>::new();
    for page in pages {
        let records = page
            .iter()
            .map(|&i| {
                let a = &rows[i];
                (i, a.source, height(a.tight), a.baseline)
            })
            .collect();
        let Some(pairs) = docvortex_core::spatial::line_neighbors(records) else {
            continue;
        };
        for (&i, (first, last)) in page.iter().zip(pairs) {
            rows[i].neighbors = [first, last]
                .into_iter()
                .flatten()
                .map(|j| page[j])
                .collect();
            let r = &rows[i];
            if !r.eligible() {
                continue;
            }
            let ratio = r
                .neighbors
                .iter()
                .map(|&j| {
                    let b = rows[j].tight;
                    if height(b) > 0. {
                        geo::axis_overlap(r.source, b, 1, false) / height(b)
                    } else {
                        0.
                    }
                })
                .fold(0., f64::max);
            let v = counts.entry(r.run).or_default();
            v.0 += 1;
            v.1 += usize::from(ratio >= 0.25);
            rows[i].intrusion = ratio;
        }
    }
    counts
        .into_iter()
        .filter(|(_, v)| v.1 >= 3 && v.1 * 2 >= v.0)
        .map(|(k, _)| k)
        .collect()
}
/// 优先使用本行的正常次档，其次使用同段健康行，最后由墨迹高度分位数估算。
fn estimate(x: &Layout, r: &Analysis, healthy: Option<&Size>) -> Size {
    let samples = r.main.iter().map(|&i| &x.p.samples[i]).collect::<Vec<_>>();
    let em = median(samples.iter().map(|a| a.size).filter(|&f| f > 0.).collect())
        .max(quantile(
            samples.iter().map(|a| height(a.tight)).collect(),
            0.75,
        ))
        .max(0.1);
    let raw = samples
        .iter()
        .filter(|a| a.run == r.run)
        .map(|a| {
            [
                (a.origin[1] - a.source[1]).max(0.),
                (a.source[3] - a.origin[1]).max(0.),
                height(a.tight),
                a.size,
            ]
        })
        .collect::<Vec<_>>();
    if let Some(v) = offsets(&raw, em) {
        return v;
    }
    if let Some(&v) = healthy.filter(|v| v[0] + v[1] <= 1.5 * em) {
        return v;
    }
    let pad = (0.08 * em).max(0.5);
    [
        quantile(
            samples
                .iter()
                .map(|a| (a.origin[1] - a.tight[1]).max(0.))
                .collect(),
            0.9,
        ) + pad,
        quantile(
            samples
                .iter()
                .map(|a| (a.tight[3] - a.origin[1]).max(0.))
                .collect(),
            0.9,
        ) + pad,
    ]
}
/// 应用重复异常确认结果；原始行的纵向边缘无法由显式字形解释时保留已有版式。
pub(super) fn repair(x: &Layout, plan: &mut Plan) {
    let mut rows =
        x.p.lines
            .iter()
            .filter_map(|ids| analyze(x, ids))
            .collect::<Vec<_>>();
    let confirmed = confirmed(x, &mut rows);
    let mut donors = HashMap::<usize, [Vec<f64>; 2]>::new();
    for r in rows
        .iter()
        .filter(|r| confirmed.contains(&r.run) && !r.candidate())
    {
        let pair = donors.entry(r.run).or_default();
        for &i in &r.main {
            let a = &x.p.samples[i];
            pair[0].push((a.origin[1] - a.source[1]).max(0.));
            pair[1].push((a.source[3] - a.origin[1]).max(0.));
        }
    }
    let healthy = donors
        .into_iter()
        .filter(|(_, v)| v[0].len() >= 20)
        .map(|(i, d)| (i, d.map(median)))
        .collect::<HashMap<_, _>>();
    for r in &rows {
        let i = r.ids[0];
        let key = x.key(i);
        let l = x.frames[i].line;
        let run = &x.p.runs[r.run];
        let trim = confirmed.contains(&r.run)
            && (r.candidate() || run.strong || run.sibling)
            && r.eligible();
        if !trim && !r.split && !plan.lines.contains_key(&key) {
            continue;
        }
        let ink = union(r.ids.iter().map(|&i| x.frames[i].tight));
        let current = plan.lines.entry(key).or_insert_with(|| Repair {
            source_bbox: l.source_bbox.unwrap_or(l.bbox),
            layout_bbox: l.bbox,
            ink_bbox: ink,
            em_height: l.effective_height,
            state: "healthy",
            confidence: 1.,
            ..Default::default()
        });
        current.split_y_candidate = r.split;
        current.baseline = Some(r.baseline);
        current.run_key = x.keys[r.run].value();
        if !trim {
            continue;
        }
        let tight = union(r.ids.iter().map(|&i| x.p.samples[i].tight)).unwrap();
        let [a, d] = estimate(x, r, healthy.get(&r.run));
        let mut top = (r.baseline - a).min(tight[1]);
        let mut bottom = (r.baseline + d).max(tight[3]);
        for &j in &r.neighbors {
            let other = rows[j].baseline;
            let mid = (r.baseline + other) / 2.;
            if other < r.baseline {
                top = top.max(mid.min(tight[1]))
            } else {
                bottom = bottom.min(mid.max(tight[3]))
            }
        }
        let explicit = union(r.ids.iter().map(|&i| x.p.samples[i].source)).unwrap();
        let tolerance = (0.05 * height(l.bbox)).max(1.05);
        let preserve = [1, 3]
            .iter()
            .any(|&k| (explicit[k] - l.bbox[k]).abs() > tolerance);
        if preserve {
            top = l.bbox[1];
            bottom = l.bbox[3]
        }
        let old = current.layout_bbox;
        let Some(b) = geo::clip(
            Some([old[0], top, old[2], bottom]),
            x.sizes[x.frames[i].page],
        ) else {
            continue;
        };
        current.layout_bbox = b;
        current.ink_bbox = ink;
        current.em_height = if preserve {
            l.effective_height
        } else {
            (bottom - top).max(0.1)
        };
        current.state = if current.state == "repair_x" {
            "repair_xy"
        } else {
            "trim_y"
        };
        current.confidence = r.coverage.min(r.share);
        current.y_intrusion_ratio = r.intrusion;
    }
}
