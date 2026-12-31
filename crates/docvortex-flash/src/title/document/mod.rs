//! 结合校准后的字号与原有排版尺度，只在页面间获得重复支持时恢复结构标题。
use super::*;
use page::Prepared;
use std::collections::BTreeSet;
mod recurrent;
pub(crate) use recurrent::{small, unknown};

/// 用字体族、标志、四分之一点字号和方向匹配不同页面的同式标题。
fn key(l: &Item) -> Option<(String, i32, i64, i32)> {
    let (s, flags) = l.font_signature.as_ref()?;
    if l.em_height <= 0. {
        return None;
    }
    Some((
        lines::family(s)?,
        *flags,
        (l.em_height * 4.).round_ties_even() as i64,
        l.angle,
    ))
}
/// 原始对比尺度关闭局部字形修复，独立判断可重现的章节标题。
fn legacy(
    p: &Prepared,
    n: usize,
    body: Option<&Body>,
    titles: Option<&Titles>,
) -> Result<HashSet<i64>> {
    let Some(d) = body else {
        return Ok(HashSet::new());
    };
    let mut d = d.clone();
    d.has_style_scale_repairs = false;
    let mut ls = p.lines.clone();
    for l in &mut ls {
        l.style_scale_repaired = false;
        l.structural_title = false;
        l.refresh_marker()
    }
    let captions = p
        .fixed
        .iter()
        .filter(|v| matches!(v["type"].as_str(), Some("image" | "code")))
        .map(graphics::bbox)
        .collect::<Vec<_>>();
    pages::classify(
        &mut ls,
        p.size,
        pages::Options {
            page: n,
            containers: &prototype::containers(p),
            captions: &captions,
            prose: &Default::default(),
            body: Some(&d),
            titles,
        },
    )?;
    Ok(ls
        .iter()
        .filter(|l| l.semantic_type.as_deref() == Some("paragraph_title"))
        .map(|l| l.source_index)
        .collect())
}
/// 在独立的行副本中校准尺度，保留原页语义；规则不依赖其他页的临时材料。
pub(crate) fn classify(
    pages: &mut [Prepared],
    canonical: Option<&Body>,
    prior: Option<&Body>,
    titles: Option<&Titles>,
) -> Result<()> {
    let Some(d) = canonical.filter(|d| d.has_style_scale_repairs) else {
        return Ok(());
    };
    let mut support = BTreeMap::<_, HashMap<usize, usize>>::new();
    for (n, p) in pages.iter_mut().enumerate() {
        let mut probe = p.lines.clone();
        for l in &mut probe {
            l.style_scale_repaired = true;
            l.structural_title = false;
            l.refresh_marker()
        }
        let candidates = candidates(&probe, n, p.size, p.preserve, &prototype::containers(p), d)?;
        let sources = candidates
            .iter()
            .map(|&i| probe[i].source_index)
            .collect::<HashSet<_>>();
        if sources.is_empty() {
            continue;
        }
        let original = legacy(p, n, prior, titles)?;
        for l in &mut p.lines {
            if !sources.contains(&l.source_index) {
                continue;
            }
            let b = geo::rotate(l.source_bbox.unwrap_or(l.bbox), p.size, l.angle);
            let ratio = (b[3] - b[1]) / d.body_height.max(0.1);
            let old = original.contains(&l.source_index);
            if old || ratio >= 1.8 || !l.regular(Some(d)) {
                l.semantic_type = Some("paragraph_title".into());
                l.structural_title = true;
                if !old
                    && ratio >= 1.8
                    && let Some(k) = key(l)
                {
                    *support.entry(k).or_default().entry(n).or_default() += 1;
                }
            }
        }
    }
    support.retain(|_, v| v.len() >= 2 || v.values().any(|&t| t >= 3));
    if !support.is_empty() {
        for p in pages {
            p.use_canonical = true;
            for l in &mut p.lines {
                if key(l).is_some_and(|k| support.contains_key(&k)) {
                    l.style_scale_repaired = true
                }
            }
        }
    }
    Ok(())
}
/// 在校准字号与原始框的两种尺度上检查段落转折，候选只能由稳定正文栏支撑。
pub(crate) fn candidates(
    ls: &[Item],
    n: usize,
    size: Size,
    preserve: bool,
    containers: &[Box4],
    d: &Body,
) -> Result<Vec<usize>> {
    let em = d.body_height.max(0.1);
    let mut strong = vec![];
    let mut starts = vec![];
    for a in ls
        .iter()
        .filter(|l| l.semantic_type.is_none())
        .map(|l| l.angle)
        .collect::<BTreeSet<_>>()
    {
        let mut rows = ls
            .iter()
            .enumerate()
            .filter(|(_, l)| l.angle == a && l.semantic_type.is_none())
            .map(|(i, line)| {
                let b = geo::rotate(line.source_bbox.unwrap_or(line.bbox), size, a);
                lines::Row {
                    i,
                    line,
                    b,
                    h: line.height(b),
                }
            })
            .collect::<Vec<_>>();
        if rows.len() < 4 {
            continue;
        }
        rows.sort_by(lines::Row::cmp);
        let [w, h] = if matches!(a, 90 | 270) {
            [size[1], size[0]]
        } else {
            size
        };
        let scale = median(rows.iter().map(|r| r.line.canonical(r.b)).collect());
        let lanes = lines::lanes::infer(&rows, w, scale, true);
        let physical = lane::gaps(
            ls,
            &rows.iter().copied().map(Slot::from).collect::<Vec<_>>(),
        )?;
        let boxes = containers
            .iter()
            .map(|&b| geo::rotate(b, size, a))
            .collect::<Vec<_>>();
        let mut anchors = Vec::<(f64, f64)>::new();
        for r in &rows {
            let l = r.line;
            let b = r.b;
            if preserve && l.title_suppressed || n == 0 && cy(b) < 0.64 * h {
                continue;
            }
            let Some(lane) = lanes
                .iter()
                .rev()
                .filter(|lane| {
                    !lane.span
                        && lane.rows.len() >= 3
                        && (lane.left - em..=lane.right + em).contains(&cx(b))
                })
                .max_by(|p, q| {
                    p.rows
                        .len()
                        .cmp(&q.rows.len())
                        .then((p.right - p.left).total_cmp(&(q.right - q.left)))
                })
            else {
                continue;
            };
            let w = (lane.right - lane.left).max(0.1);
            let wr = r.width() / w;
            let left = (b[0] - lane.left) / em;
            let normal = l.regular(Some(d));
            if !(0.75..=1.35).contains(&(l.canonical(b) / em))
                || wr > 0.8
                || left > 0.75
                || left < (if normal { -0.75 } else { -3. })
                || inside(b, &boxes)
            {
                continue;
            }
            if !rows.iter().any(|s| {
                s.i != r.i
                    && b[1] < s.b[1]
                    && s.b[1] - b[3] <= 3. * em
                    && (lane.left - em..=lane.left + 3.5 * em).contains(&s.b[0])
                    && s.width() >= 0.4 * w
            }) {
                continue;
            }
            let [above, below] = physical[&l.source_index];
            let layout = (b[3] - b[1]) / em;
            if normal && layout < 1.3 && l.font_coverage < 0.75 {
                continue;
            }
            let transition = above.zip(below).is_some_and(|(x, y)| {
                let standard = x >= 0.65 * em && y >= 0.35 * em && (!normal || y <= 1.5 * em);
                let wide = x >= 0.5 * em
                    && (0.45 * em..=0.7 * em).contains(&y)
                    && wr >= 0.75
                    && l.font_coverage <= 0.7
                    && layout >= 1.8
                    && !anchors.iter().any(|&(left, y)| {
                        (left - lane.left).abs() <= em && cy(b) - y > 0. && cy(b) - y <= 12. * em
                    });
                let compact = x >= 0.65 * em
                    && y >= 0.15 * em
                    && wr <= 0.45
                    && l.font_coverage >= 0.75
                    && layout <= 1.3;
                standard || wide || compact
            });
            if transition || above.is_none() && below.is_some_and(|v| v >= 0.6 * em) && !normal {
                strong.push(r.i);
                anchors.push((lane.left, cy(b)));
            } else if above.is_none()
                && b[1] <= 0.18 * h
                && wr <= 0.6
                && (l.font_coverage >= 0.75 || !normal && l.font_coverage >= 0.5)
            {
                starts.push(r.i)
            }
        }
    }
    let signature = |i: usize| {
        ls[i]
            .font_signature
            .as_ref()
            .map(|(name, flags)| (lines::family(name), *flags))
    };
    let families = strong
        .iter()
        .filter_map(|&i| signature(i))
        .collect::<HashSet<_>>();
    strong.extend(starts.into_iter().filter(|&i| {
        !ls[i].regular(Some(d)) || signature(i).is_some_and(|k| families.contains(&k))
    }));
    Ok(strong)
}
