//! 归并独立图形和相邻标签；图形竞争以同一视觉行为最小单位，保护题注、正文尾行和分式。
use super::*;
use filled::Region;
struct Candidate {
    core: Box4,
    lane: Option<usize>,
    scale: f64,
    strict: bool,
    ids: Ids,
}
#[derive(Default)]
pub(crate) struct Scene {
    candidates: Vec<Candidate>,
    lanes: Vec<Size>,
    isolated: Vec<Box4>,
    em: f64,
    cores: Vec<Box4>,
    output: Output,
}
#[derive(Default)]
pub(crate) struct Output {
    pub blocks: Vec<Value>,
    pub claimed: Ids,
    pub deferred: Vec<Region>,
    pub detached: Vec<Vec<i64>>,
    pub owners: BTreeMap<usize, Ids>,
}
/// 横、竖方向均按短边回退估计标签高度。
fn label_height(l: &Item) -> f64 {
    (if l.effective_height != 0. {
        l.effective_height
    } else {
        side(l.bbox)
    })
    .max(0.1)
}
/// 先按栏中心覆盖、再按横向重叠和到边界距离确定归属。
fn lane(b: Box4, lanes: &[Size]) -> usize {
    let x = cx(b);
    let score = |[l, r]: Size| {
        let inside = (l..=r).contains(&x);
        (
            inside,
            (b[2].min(r) - b[0].max(l)).max(0.),
            if inside {
                0.
            } else {
                -(x - l).abs().min((x - r).abs())
            },
        )
    };
    lanes
        .iter()
        .enumerate()
        .rev()
        .max_by(|a, b| score(*a.1).partial_cmp(&score(*b.1)).unwrap())
        .map_or(0, |(i, _)| i)
}
/// 强图形核心仅在明确覆盖单栏时锁定栏号。
fn single(b: Box4, lanes: &[Size], em: f64) -> Option<usize> {
    let t = em.max(1.);
    let mut ids = lanes.iter().enumerate().filter(|&(_, &[l, r])| {
        (b[2].min(r) - b[0].max(l)).max(0.) / width(b).max(0.1) >= 0.9
            && b[0] >= l - t
            && b[2] <= r + t
    });
    let i = ids.next()?.0;
    ids.next().is_none().then_some(i)
}
/// 按原文栏带估计图所属位置，无法确定时退回整页。
fn columns(lines: &[&Item], size: Size) -> Vec<Size> {
    let horizontal = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.angle == 0)
        .map(|(i, l)| lines::Row::at(i, l, size))
        .collect::<Vec<_>>();
    let mut lanes = vec![];
    if !horizontal.is_empty() {
        let em = median(horizontal.iter().map(|r| r.h).collect());
        lanes.extend(
            lines::lanes::infer(&horizontal, size[0], em, true)
                .into_iter()
                .filter(|v| !v.span)
                .map(|v| [v.left, v.right]),
        )
    }
    if lanes.is_empty() {
        lanes.push([0., size[0]])
    }
    lanes
}
/// 图中可见坐标标签允许一定外伸，紧邻的来源说明和编号正文保持独立。
fn label(l: &Item, c: &Candidate, em: f64) -> bool {
    let core = c.core;
    let b = l.bbox;
    if re!(r"(?i)^\s*(?:sources?|notes?|资料来源|数据来源|来源|注)\s*[:：]").is_match(&l.text)||geo::overlap(l.ink(),core,false)<0.5&&re!(r"^\s*(?:\d+[.、]\s*[\u4e00-\u9fff]|[（(][一二三四五六七八九十]+[）)]|[一二三四五六七八九十]+、)").is_match(&l.text){return false}
    if geo::contains(core, geo::center(b)) {
        return true;
    }
    let h = label_height(l);
    let (len, span) = if matches!(l.angle, 90 | 270) {
        (height(b), height(core))
    } else {
        (width(b), width(core))
    };
    let dx = (core[0] - b[2]).max(b[0] - core[2]).max(0.);
    let dy = (core[1] - b[3]).max(b[1] - core[3]).max(0.);
    let x = geo::axis_overlap(b, core, 0, true) >= 0.15;
    if matches!(l.angle, 0 | 180)
        && (len <= 8. * h && len <= 0.45 * span
            || re!(r"^\s*(?:\d{4}\s*\([A-Za-z]+\)\s*){2,}\s*$").is_match(&l.text)
                && len <= 1.15 * span)
        && x
        && dy <= 2.5 * em
    {
        return true;
    }
    if len > (5. * h).min(0.5 * span) {
        return false;
    }
    if x {
        return dy <= c.scale * em;
    }
    if geo::axis_overlap(b, core, 1, true) >= 0.15 {
        return dx <= (c.scale * em).max(0.2 * width(core));
    }
    dx.hypot(dy) <= c.scale.min(1.5) * em
}
/// 图左下角的整行外部链接保留为导航文字。
fn external(l: &Item, b: Box4, rasters: &[Box4]) -> bool {
    let r = l.ink();
    let h = l.height(r);
    l.angle == 0
        && (0.0..=1.5 * h).contains(&(r[1] - b[3]))
        && (r[0] - b[0]).abs() <= h
        && rasters
            .iter()
            .any(|&img| geo::overlap(b, img, false) >= 0.95)
}
/// 上一行接近满栏并延续相同字体时，图顶附近的短行仍归正文。
fn tails(lines: &[&Item], cs: &[Candidate], lanes: &[Size], em: f64) -> Ids {
    let mut keep = Ids::new();
    let horizontal = lines
        .iter()
        .copied()
        .filter(|l| l.angle == 0)
        .map(|l| (l, lane(l.bbox, lanes)))
        .collect::<Vec<_>>();
    for &(tail, i) in &horizontal {
        let b = tail.bbox;
        let [left, right] = lanes[i];
        let w = (right - left).max(0.1);
        if width(b) > 0.5 * w {
            continue;
        }
        let matched = cs
            .iter()
            .filter(|c| {
                c.lane.is_none_or(|n| n == i) && b[3] <= c.core[1] + 0.25 * em && label(tail, c, em)
            })
            .collect::<Vec<_>>();
        if matched.is_empty() {
            continue;
        }
        let ht = tail.height(b);
        if horizontal.iter().any(|&(l, j)| {
            let p = l.bbox;
            let h = l.height(p);
            l.source_index != tail.source_index
                && i == j
                && (-0.25 * em..=0.75 * em).contains(&(b[1] - p[3]))
                && (p[0] - b[0]).abs() <= 0.75 * em
                && width(p) >= 0.75 * w
                && right - p[2] <= em
                && width(p) >= 1.5 * width(b)
                && h.max(ht) <= 1.25 * h.min(ht)
                && (l.font_signature.is_none()
                    || tail.font_signature.is_none()
                    || l.font_signature == tail.font_signature)
                && !matched.iter().any(|c| label(l, c, em))
        }) {
            keep.insert(tail.source_index);
        }
    }
    keep
}
/// 分数线上下有分子分母、左侧等式和充分留白时，整行作为图外公式处理。
pub(crate) fn fraction(lines: &[&Item], rules: &[PdfDrawingLine], core: Box4, em: f64) -> Ids {
    for d in rules {
        let b = d.bbox;
        if d.orientation != Orientation::Horizontal
            || !(em..=4. * em).contains(&width(b))
            || core[0] > b[0]
            || b[2] > core[2]
            || !(2. * em..=5. * em).contains(&(core[1] - b[3]))
        {
            continue;
        }
        let mut band = lines
            .iter()
            .copied()
            .filter(|l| {
                l.angle == 0 && l.semantic_type.is_none() && (cy(l.ink()) - b[1]).abs() <= 1.8 * em
            })
            .collect::<Vec<_>>();
        let Some(left) = band
            .iter()
            .find(|l| {
                l.text.trim_end_matches(ucd::is_space).ends_with('=')
                    && (0.0..=em).contains(&(b[0] - l.ink()[2]))
            })
            .map(|l| l.ink()[0])
        else {
            continue;
        };
        band.sort_by(|l, r| l.ink()[0].total_cmp(&r.ink()[0]));
        let mut members = Ids::new();
        let mut right = left;
        let (mut top, mut bottom) = (false, false);
        let mut low = f64::NEG_INFINITY;
        for l in band {
            let r = l.ink();
            if r[0] < left {
                continue;
            }
            let condition = re!(r"(?i)^(?:for|if|where)\b.*[<>=≤≥]")
                .is_match(l.text.trim_matches(ucd::is_space));
            if r[0] - right > (if condition { 4. } else { 2.5 }) * em
                || !condition && re!(r"[a-zA-Z]{4,}").is_match(&l.text)
            {
                break;
            }
            members.insert(l.source_index);
            right = right.max(r[2]);
            low = low.max(r[3]);
            if b[0] - 0.2 * em <= r[0] && r[0] < r[2] && r[2] <= b[2] + 0.2 * em {
                top |= (0.0..=em).contains(&(b[1] - r[3]));
                bottom |= (0.0..=em).contains(&(r[1] - b[3]))
            }
        }
        if top && bottom && low + em <= core[1] {
            return members;
        }
    }
    Ids::new()
}
/// 无文字或没有足够线条但具有独立矢量证据的图块仍保留裁图范围。
fn empty(b: Box4) -> Value {
    json!({"type":"image","content":"","bbox":b,"angle":0})
}
/// 检测图形核心和填充区域；此阶段仅读取已筛选行与原始页两个视图。
pub(crate) fn detect(
    s: &Source,
    tables: &[Box4],
    taken: &Ids,
    cores: &[Box4],
    all: Option<&[&Item]>,
    defer: bool,
) -> Scene {
    let mut scene = Scene::default();
    let mut isolated = paths::isolated(s);
    let lines = s
        .lines
        .iter()
        .filter(|l| !taken.contains(&l.source_index))
        .collect::<Vec<_>>();
    let blocked = |b| tables.iter().any(|&r| geo::overlap(b, r, true) >= 0.5);
    if lines.len() < 2 {
        scene.output.blocks = isolated
            .into_iter()
            .filter(|&b| !blocked(b))
            .map(empty)
            .collect();
        return scene;
    }
    if s.drawings.len() < 4 && cores.is_empty() && s.snap.paths.len() < 4 {
        return scene;
    }
    let em = s.graphic_height(median(lines.iter().map(|l| label_height(l)).collect()));
    let filled = filled::detect(
        s,
        &lines,
        tables.iter().chain(cores).copied().collect(),
        em,
        all,
        taken,
    );
    if s.drawings.len() < 4 && cores.is_empty() && filled.is_empty() {
        return scene;
    }
    isolated.extend(paths::containers(s, em).into_iter().filter(|&b| {
        !s.lines
            .iter()
            .any(|l| geo::overlap(l.bbox, b, false) > 0.05)
            && !s.images.iter().any(|&r| geo::overlap(b, r, true) > 0.2)
    }));
    let lanes = columns(&lines, s.size);
    let mut drawings = vec![];
    for ids in paths::components(&s.drawings, (0.75 * em).max(2.)) {
        let n = ids
            .iter()
            .filter(|&&i| s.drawings[i].orientation == Orientation::Horizontal)
            .count();
        if n < 2 || ids.len() - n < 2 {
            continue;
        }
        let b = union(ids.into_iter().map(|i| s.drawings[i].bbox)).unwrap();
        if width(b) < 4. * em
            || height(b) < 3. * em
            || width(b) > 0.5 * s.size[0]
            || height(b) > 0.5 * s.size[1]
            || blocked(b)
            || !s.raster.discarded.is_empty() && filled::prose(s, b, &lines, em)
        {
            continue;
        }
        drawings.push(b)
    }
    let axes = chart::axes(s);
    let mut cs = drawings
        .iter()
        .copied()
        .filter(|&b| !cores.iter().any(|&r| geo::overlap(b, r, true) >= 0.5))
        .map(|b| Candidate {
            core: b,
            lane: Some(lane(b, &lanes)),
            scale: 2.5,
            strict: false,
            ids: Ids::new(),
        })
        .collect::<Vec<_>>();
    for &b in cores {
        if blocked(b) {
            continue;
        }
        let scale = if drawings
            .iter()
            .any(|&r| geo::overlap(b, r, true) >= 0.5 && geo::area(r) >= 0.8 * geo::area(b))
        {
            2.5
        } else {
            1.
        };
        let strict = axes
            .iter()
            .any(|&r| geo::overlap(b, r, false) >= 0.98 && geo::overlap(r, b, false) >= 0.98);
        cs.push(Candidate {
            core: b,
            lane: single(b, &lanes, em),
            scale,
            strict,
            ids: Ids::new(),
        })
    }
    let extra = filled
        .into_iter()
        .filter(|r| {
            !cs.iter()
                .any(|c| geo::overlap(c.core, r.bbox, true) >= 0.25)
        })
        .collect::<Vec<_>>();
    if defer {
        scene.output.deferred = extra
    } else {
        cs.extend(extra.into_iter().map(|r| Candidate {
            core: r.bbox,
            lane: None,
            scale: 2.5,
            strict: true,
            ids: Ids::new(),
        }))
    }
    scene.isolated = isolated;
    scene.candidates = cs;
    scene.lanes = lanes;
    scene.cores = cores.to_vec();
    scene.em = em;
    scene
}
/// 同一视觉行的片段必须能全部归入目标图，按内部中心点数、平均距离和候选顺序择优。
fn choose(
    row: &[&Item],
    index: usize,
    cs: &[Candidate],
    em: f64,
    links: &Ids,
    rasters: &[Box4],
) -> Option<usize> {
    cs.iter()
        .enumerate()
        .filter_map(|(i, c)| {
            if c.lane.is_some_and(|j| j != index)
                || row.iter().any(|l| {
                    links.contains(&l.source_index) && external(l, c.core, rasters)
                        || if c.strict {
                            geo::overlap(l.bbox, c.core, false) < 0.95
                        } else {
                            !label(l, c, em)
                        }
                })
            {
                return None;
            }
            let count = row
                .iter()
                .filter(|l| geo::contains(c.core, geo::center(l.bbox)))
                .count();
            let d = fmean(
                &row.iter()
                    .map(|l| distance(l.bbox, c.core))
                    .collect::<Vec<_>>(),
            );
            Some((std::cmp::Reverse(count), d, i))
        })
        .min_by(|a, b| a.partial_cmp(b).unwrap())
        .map(|v| v.2)
}
/// 认领视觉行后按页面位置输出，保存每块的行索引以便随后与栅格、公式协商。
pub(crate) fn assign(s: &mut Source, scene: Scene, taken: &Ids, links: &Ids) -> Result<Output> {
    let Scene {
        mut candidates,
        lanes,
        isolated,
        em,
        cores,
        mut output,
    } = scene;
    if candidates.is_empty() {
        return Ok(output);
    }
    let mut protected = protect(
        &mut s.lines,
        &candidates.iter().map(|c| c.core).collect::<Vec<_>>(),
        em,
        taken,
    );
    let lines = s
        .lines
        .iter()
        .filter(|l| !taken.contains(&l.source_index))
        .collect::<Vec<_>>();
    protected.extend(tails(&lines, &candidates, &lanes, em));
    let mut detached = vec![];
    for core in cores {
        if !isolated.contains(&core) && candidates.iter().any(|c| c.core == core) {
            let ids = fraction(&lines, &s.drawings, core, em);
            if !ids.is_empty() {
                protected.extend(&ids);
                detached.push((core, ids))
            }
        }
    }
    let mut rows = indexmap::IndexMap::new();
    for &l in &lines {
        let (kind, id) = l
            .visual_row_id
            .map_or((true, l.source_index), |v| (false, v as i64));
        rows.entry((l.angle, kind, id, lane(l.bbox, &lanes)))
            .or_insert_with(Vec::new)
            .push(l);
    }
    for ((_, _, _, index), row) in rows {
        if row.iter().any(|l| protected.contains(&l.source_index)) {
            continue;
        }
        if let Some(i) = choose(&row, index, &candidates, em, links, &s.images) {
            candidates[i].ids.extend(row.iter().map(|l| l.source_index))
        }
    }
    let by_id = lines
        .iter()
        .map(|&l| (l.source_index, l))
        .collect::<HashMap<_, _>>();
    let mut pairs = vec![];
    for c in candidates {
        if isolated.iter().any(|&b| {
            geo::overlap(c.core, b, false) >= 0.95 && geo::overlap(b, c.core, false) >= 0.95
        }) {
            pairs.push((empty(c.core), None));
            continue;
        }
        let members = c
            .ids
            .iter()
            .filter_map(|i| by_id.get(i).copied())
            .collect::<Vec<_>>();
        if let Some((_, ids)) = detached.iter().find(|(b, _)| *b == c.core) {
            output.detached.push(ids.iter().copied().collect())
        } else if members.len() < 2 {
            continue;
        }
        let mut block = if members.is_empty() {
            empty(c.core)
        } else {
            let text = content(&members, s.size, false)?;
            if text.is_empty() {
                continue;
            }
            let b = members
                .iter()
                .fold(c.core, |b, l| geo::union_pair(b, l.bbox));
            json!({"type":"image","content":text,"bbox":b,"angle":0})
        };
        block["_native_numeric_grid"] = caption::grid(&members).into();
        lines::retain_members(&mut block, members.iter().copied(), s.roles.diagnostics);
        let ids = members.iter().map(|l| l.source_index).collect::<Ids>();
        output.claimed.extend(&ids);
        pairs.push((block, Some(ids)))
    }
    pairs.sort_by(|a, b| order(bbox(&a.0), bbox(&b.0)));
    for (i, (block, ids)) in pairs.into_iter().enumerate() {
        if let Some(ids) = ids {
            output.owners.insert(i, ids);
        }
        output.blocks.push(block)
    }
    Ok(output)
}
