//! 标题样式原型按字体、字重、相对字号、对齐和页数建立，单一位置不足以确认。
use super::*;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Titles {
    pub prototypes: Vec<Prototype>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Prototype {
    pub font_family: String,
    pub font_flags: i32,
    pub height_ratio: f64,
    pub weight: Option<f64>,
    pub alignment: String,
    pub anchor_offset: f64,
    pub support_count: usize,
    pub support_pages: usize,
}
/// 同时考虑字重的绝对差和比例，缺失的值不排斥候选。
fn weights(a: Option<f64>, b: Option<f64>) -> bool {
    a.zip(b)
        .is_none_or(|(x, y)| (x - y).abs() < 100. || x.max(y) < 1.15 * x.min(y))
}
/// 显式字重后缀兼容仅用于判断已知原型的字号冲突。
fn compatible(a: &str, b: &str) -> bool {
    a == b
        || [",bold", "bold", ",regular", "regular", ",medium", "medium"]
            .iter()
            .any(|s| a.strip_suffix(s) == Some(b) || b.strip_suffix(s) == Some(a))
}
/// 将行中心和左端与栏边界的差换算为相对偏移，居中优先。
fn alignment(b: Box4, lane: &Lane, h: f64) -> Option<(&'static str, f64)> {
    let w = lane.width();
    let offset = (cx(b) - (lane.left + lane.right) * 0.5) / w;
    if offset.abs() <= 0.12 && b[2] - b[0] <= 0.85 * w {
        Some(("center", offset))
    } else if (b[0] - lane.left).abs() <= 3. * h {
        Some(("left", (b[0] - lane.left) / w))
    } else {
        None
    }
}
/// 区分命中最稳定的原型和仅在字号上明显冲突的候选。
pub(crate) fn evaluate<'a>(
    r: lines::Row,
    lane: &Lane,
    body: Option<&Body>,
    titles: Option<&'a Titles>,
) -> (Option<&'a Prototype>, bool) {
    let l = r.line;
    let (Some(body), Some(titles), Some((font, flags))) = (body, titles, &l.font_signature) else {
        return (None, false);
    };
    if l.font_coverage < 0.75 {
        return (None, false);
    }
    let (Some(name), Some((mode, offset))) =
        (lines::family(font), alignment(r.b, lane, body.body_height))
    else {
        return (None, false);
    };
    let ratio = r.h / body.body_height.max(0.1);
    let mut found: Option<&Prototype> = None;
    let mut conflict = false;
    for p in &titles.prototypes {
        if p.font_flags != *flags
            || p.alignment != mode
            || (p.anchor_offset - offset).abs() > 0.15
            || !weights(p.weight, l.dominant_font_weight)
        {
            continue;
        }
        let delta = (p.height_ratio - ratio).abs();
        if p.font_family == name
            && delta <= 0.1 * p.height_ratio
            && found.is_none_or(|old| {
                (old.support_pages, old.support_count) < (p.support_pages, p.support_count)
            })
        {
            found = Some(p)
        }
        if compatible(&p.font_family, &name) && delta > 0.15 * p.height_ratio {
            conflict = true
        }
    }
    (found, conflict)
}

#[derive(Debug)]
struct Seed {
    family: String,
    flags: i32,
    ratio: f64,
    weight: Option<f64>,
    mode: &'static str,
    offset: f64,
    page: usize,
}
/// 选取字族、对齐和字重兼容且落在当前原型中位数邻域的首个簇。
fn accepts(s: &Seed, group: &[Seed]) -> bool {
    let first = &group[0];
    if s.family != first.family || s.flags != first.flags || s.mode != first.mode {
        return false;
    }
    let ratio = median(group.iter().map(|r| r.ratio).collect());
    let offset = median(group.iter().map(|r| r.offset).collect());
    (s.ratio - ratio).abs() <= 0.1 * ratio
        && (s.offset - offset).abs() <= 0.12
        && weights(
            s.weight,
            profile::middle(group.iter().filter_map(|r| r.weight)),
        )
}
/// 页面已有的独立容器作为标题屏障，行内视觉对象仍保留其宿主行的排版角色。
pub(crate) fn containers(p: &page::Prepared) -> Vec<Box4> {
    p.fixed
        .iter()
        .filter(|v| !v["_inline_visual_row_id"].is_i64())
        .map(graphics::bbox)
        .collect()
}
/// 在独立行副本上进行不依赖标题原型的第一次判定，每个视觉行至多提供一次样式证据。
fn collect(p: &page::Prepared, n: usize, d: &Body, seeds: &mut Vec<Seed>) -> Result<()> {
    let mut probe = p.lines.clone();
    for l in &mut probe {
        l.refresh_marker()
    }
    let boxes = containers(p);
    pages::classify(
        &mut probe,
        p.size,
        pages::Options {
            page: n,
            containers: &boxes,
            captions: &[],
            prose: &Default::default(),
            body: Some(d),
            titles: None,
        },
    )?;
    let mut seen = HashSet::new();
    for (a, rows) in lines::oriented(&probe, p.size) {
        let em = median(rows.iter().map(|r| r.h).collect());
        let width = p.size[usize::from(matches!(a, 90 | 270))];
        let local = boxes
            .iter()
            .map(|&b| geo::rotate(b, p.size, a))
            .collect::<Vec<_>>();
        for lane in lines::lanes::infer(&rows, width, em, true)
            .into_iter()
            .map(Lane::from)
        {
            for r in &lane.rows {
                let l = &probe[r.i];
                let ratio = r.h / d.body_height;
                let large = n > 0
                    && l.semantic_type.is_none()
                    && ratio >= 1.3
                    && r.width() <= 0.8 * width
                    && !inside(r.b, &local);
                if !large && l.semantic_type.as_deref() != Some("paragraph_title")
                    || l.font_coverage < 0.75
                {
                    continue;
                }
                let Some((name, flags)) = &l.font_signature else {
                    continue;
                };
                let key = (a, l.visual_row_id.map_or(l.source_index, |v| v as i64));
                if seen.contains(&key) {
                    continue;
                }
                if let Some((mode, offset)) = alignment(r.b, &lane, d.body_height)
                    && let Some(family) = lines::family(name)
                {
                    seeds.push(Seed {
                        family,
                        flags: *flags,
                        ratio,
                        weight: l.dominant_font_weight,
                        mode,
                        offset,
                        page: n,
                    });
                    seen.insert(key);
                }
            }
        }
    }
    Ok(())
}
/// 保留至少三行或两页支持的标题原型，稳定地按支持页数与样本数排序。
pub(crate) fn infer(pages: &[page::Prepared], body: Option<&Body>) -> Result<Option<Titles>> {
    let Some(d) = body else { return Ok(None) };
    let mut seeds = vec![];
    for (n, p) in pages.iter().enumerate() {
        collect(p, n, d, &mut seeds)?
    }
    seeds.sort_by(|a, b| {
        (&a.family, a.flags, a.mode)
            .cmp(&(&b.family, b.flags, b.mode))
            .then(a.ratio.total_cmp(&b.ratio))
    });
    let mut groups = Vec::<Vec<Seed>>::new();
    for s in seeds {
        match groups.iter_mut().find(|g| accepts(&s, g)) {
            Some(g) => g.push(s),
            None => groups.push(vec![s]),
        }
    }
    let mut prototypes = vec![];
    for g in groups {
        let support_pages = g.iter().map(|s| s.page).collect::<HashSet<_>>().len();
        if g.len() < 3 && support_pages < 2 {
            continue;
        }
        prototypes.push(Prototype {
            font_family: g[0].family.clone(),
            font_flags: g[0].flags,
            height_ratio: median(g.iter().map(|s| s.ratio).collect()),
            weight: profile::middle(g.iter().filter_map(|s| s.weight)),
            alignment: g[0].mode.into(),
            anchor_offset: median(g.iter().map(|s| s.offset).collect()),
            support_count: g.len(),
            support_pages,
        });
    }
    prototypes.sort_by_key(|p| std::cmp::Reverse((p.support_pages, p.support_count)));
    Ok((!prototypes.is_empty()).then_some(Titles { prototypes }))
}
