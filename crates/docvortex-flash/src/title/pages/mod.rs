//! 逐个排版方向确定主标题、节标题和图注边界，布尔保护状态在判定结束后仍被正文组段复用。
use super::*;
use std::collections::BTreeSet;
pub(crate) mod captions;
mod cross;
mod front;
pub(crate) use captions::continuations;

pub(crate) struct Options<'a> {
    pub page: usize,
    pub containers: &'a [Box4],
    pub captions: &'a [Box4],
    pub prose: &'a BTreeSet<i64>,
    pub body: Option<&'a Body>,
    pub titles: Option<&'a Titles>,
}
/// 转正后的水平宽度。
fn width(b: Box4) -> f64 {
    b[2] - b[0]
}
/// 两行的非负纵向距离。
fn gap(a: Box4, b: Box4) -> f64 {
    (b[1] - a[3]).max(a[1] - b[3]).max(0.)
}
/// 判断当前是否为段落题名，保留文档标题的独立角色。
fn heading(l: &Item) -> bool {
    l.semantic_type.as_deref() == Some("paragraph_title")
}
/// 缺失字体时宽容处理，两个已知字体必须共享字体族。
fn family(a: &Item, b: &Item) -> bool {
    a.font_signature.is_none() || b.font_signature.is_none() || a.same_family(b)
}
/// 句末允许中英文括号及引号作为收尾。
fn terminal(l: &Item) -> bool {
    re!(r#"[.!?。！？][\]\)}）】》”’'"]*$"#).is_match(l.text.trim_end_matches(ucd::is_space))
}
/// 对重复网格内成对出现的短标签与图表相邻的拆行整体抑制标题晋升。
fn protected(ls: &[Item], rows: &[Slot], lanes: &[Lane], boxes: &[Box4], em: f64) -> BTreeSet<i64> {
    let mut candidates = vec![];
    for (n, lane) in lanes.iter().enumerate().filter(|(_, l)| !l.span) {
        let w = lane.width();
        for pair in lane.rows.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if ls[a.i].semantic_type.is_none()
                && ls[b.i].semantic_type.is_none()
                && a.width() <= 0.35 * w
                && b.width() >= (0.6 * w).max(1.8 * a.width())
                && (a.b[0] - b.b[0]).abs() <= 0.75 * em
                && (-0.25 * em..=0.75 * em).contains(&a.gap(b, ls))
            {
                candidates.push((n, ls[a.i].source_index, cy(a.b)))
            }
        }
    }
    let mut out = BTreeSet::new();
    if !candidates.is_empty() {
        let groups = docvortex_core::statistics::ordered_clusters(
            candidates.iter().map(|v| v.2).collect(),
            0.5 * em,
            0.,
            false,
        )
        .unwrap_or_default();
        let pairs = groups
            .iter()
            .filter(|g| {
                g.iter()
                    .map(|&i| candidates[i].0)
                    .collect::<HashSet<_>>()
                    .len()
                    >= 2
            })
            .collect::<Vec<_>>();
        if pairs.len() >= 2 {
            out.extend(pairs.into_iter().flatten().map(|&i| candidates[i].1))
        }
    }
    let mut visual = BTreeMap::<usize, Vec<&Slot>>::new();
    for r in rows {
        if let Some(id) = ls[r.i].visual_row_id {
            visual.entry(id).or_default().push(r)
        }
    }
    for members in visual.values().filter(|m| m.len() >= 2) {
        let b = union(members.iter().map(|r| r.b)).unwrap();
        if boxes
            .iter()
            .any(|&v| geo::axis_overlap(b, v, 0, true) >= 0.35 && gap(b, v) <= 1.5 * em)
        {
            out.extend(members.iter().map(|r| ls[r.i].source_index))
        }
    }
    out
}
/// 同一水平带上至少三个小标签互证，且各自后方均有唯一更大的说明行。
fn parallel(ls: &mut [Item], rows: &[Slot], boxes: &[Box4]) {
    let mut candidates = vec![];
    for &r in rows {
        let l = &ls[r.i];
        if l.paragraph_terminal
            || l.caption_start
            || l.font_signature.is_none()
            || !(1..=6).contains(
                &l.text
                    .split(ucd::is_space)
                    .filter(|t| !t.is_empty())
                    .count(),
            )
            || re!(r"\d|[.!?：:;,]$").is_match(l.text.trim_matches(ucd::is_space))
            || r.width() > 9. * r.h
            || inside(r.b, boxes)
        {
            continue;
        }
        if rows
            .iter()
            .filter(|v| {
                v.i != r.i
                    && ls[v.i].semantic_type.is_none()
                    && (v.b[0] - r.b[0]).abs() <= 0.25 * r.h
                    && (0.5 * r.h..=2. * r.h).contains(&(v.b[1] - r.b[3]))
                    && (1.2 * r.h..=1.6 * r.h).contains(&v.h)
                    && v.width() >= 1.3 * r.width()
                    && re!(r"[A-Za-z]{2,}|[\u{3400}-\u{9fff}]")
                        .find_iter(&ls[v.i].text)
                        .take(2)
                        .count()
                        == 2
            })
            .take(2)
            .count()
            == 1
        {
            candidates.push(r)
        }
    }
    for r in &candidates {
        let mut peers = candidates
            .iter()
            .filter(|s| {
                ls[s.i].font_signature == ls[r.i].font_signature
                    && (0.9 * r.h..=1.1 * r.h).contains(&s.h)
                    && (cy(s.b) - cy(r.b)).abs() <= 0.15 * r.h
            })
            .collect::<Vec<_>>();
        if peers.len() < 3 || !peers.iter().any(|s| heading(&ls[s.i])) {
            continue;
        }
        peers.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]));
        if peers.windows(2).any(|p| p[1].b[0] - p[0].b[2] < 4. * r.h) {
            continue;
        }
        for s in peers {
            let l = &mut ls[s.i];
            l.section(l.source_index)
        }
    }
}
/// 对指定方向收集几何快照，保留行数组的原始次序和身份。
fn geometry(ls: &[Item], size: Size, a: i32, peer: bool) -> Vec<Slot> {
    ls.iter()
        .enumerate()
        .filter(|(_, l)| {
            l.angle == a
                && !l.title_suppressed
                && (l.semantic_type.is_none()
                    || if peer {
                        heading(l)
                    } else {
                        l.explicit_section_title
                    })
        })
        .map(|(i, l)| lines::Row::at(i, l, size).into())
        .collect()
}
/// 依次完成候选、栏目判定、邻行扩张和续文回退，对已经明确的行内正文只清除标题归属。
pub(crate) fn classify(ls: &mut [Item], size: Size, opts: Options) -> Result<()> {
    if opts.page > 0 {
        front::secondary(ls, size)
    }
    let angles = ls
        .iter()
        .filter(|l| l.semantic_type.is_none() && !l.title_suppressed)
        .map(|l| l.angle)
        .collect::<BTreeSet<_>>();
    for a in angles {
        let rows = geometry(ls, size, a, false);
        if rows.is_empty() {
            continue;
        }
        let em = median(rows.iter().map(|r| r.h).collect());
        let local = if matches!(a, 90 | 270) {
            [size[1], size[0]]
        } else {
            size
        };
        let mut lanes = lines::lanes::infer(
            &rows.iter().map(|r| r.row(ls)).collect::<Vec<_>>(),
            local[0],
            em,
            true,
        )
        .into_iter()
        .map(Lane::from)
        .collect::<Vec<_>>();
        for v in &mut lanes {
            v.rows.sort_by(|x, y| x.row(ls).cmp(&y.row(ls)))
        }
        let gaps = lane::gaps(ls, &rows)?;
        let rotate = |boxes: &[Box4]| {
            boxes
                .iter()
                .map(|&b| geo::rotate(b, size, a))
                .collect::<Vec<_>>()
        };
        let boxes = rotate(opts.containers);
        let mut suppressed = protected(ls, &rows, &lanes, &boxes, em);
        suppressed.extend(opts.prose);
        for r in &rows {
            if opts.prose.contains(&ls[r.i].source_index) {
                ls[r.i].title_suppressed = true
            }
        }
        let bottom = if opts.page == 0 {
            front::document(ls, &rows, &mut lanes, local, opts.body)?
        } else {
            None
        };
        let preserve = front::fallback(ls, &mut lanes, opts.body)?;
        let ctx = lane::Context {
            size: local,
            boxes: &boxes,
            bottom,
            preserve,
            gaps: &gaps,
            suppressed: &suppressed,
            body: opts.body,
            titles: opts.titles,
            page: opts.page,
        };
        cross::select(ls, &rows, &mut lanes, &ctx, false)?;
        cross::select(ls, &rows, &mut lanes, &ctx, true)?;
        for lane in &mut lanes {
            let p = lane.profile(ls)?;
            lane::classify(ls, lane, &p, &ctx)
        }
        cross::extend(ls, &rows);
        if let Some(body) = opts.body.filter(|_| opts.page == 0) {
            cross::hanging(ls, &lanes, body.body_height.max(0.1))
        }
        cross::demote(ls, &rows, &mut lanes)?;
        captions::demote(ls, &rows, &rotate(opts.captions));
        let peers = geometry(ls, size, a, true);
        captions::tails(ls, &peers);
        if opts.body.is_some_and(|d| d.has_style_scale_repairs) {
            for r in &rows {
                let l = &mut ls[r.i];
                if heading(l) && !l.structural_title {
                    l.semantic_type = None
                }
            }
        }
        let peers = geometry(ls, size, a, true);
        parallel(ls, &peers, &boxes)
    }
    for l in ls {
        if opts.prose.contains(&l.source_index)
            && matches!(
                l.semantic_type.as_deref(),
                Some("paragraph_title" | "doc_title")
            )
        {
            l.semantic_type = None
        }
    }
    Ok(())
}
