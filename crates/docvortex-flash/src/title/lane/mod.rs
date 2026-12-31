//! 栏内标题首先排除正文、表格与图注，再按上下间距及重复样式判定。
use super::*;
use std::collections::BTreeSet;
pub(crate) mod continuation;
mod select;
pub(crate) type Gaps = BTreeMap<i64, [Option<f64>; 2]>;
pub(crate) struct Context<'a> {
    pub size: Size,
    pub boxes: &'a [Box4],
    pub bottom: Option<f64>,
    pub preserve: bool,
    pub gaps: &'a Gaps,
    pub suppressed: &'a BTreeSet<i64>,
    pub body: Option<&'a Body>,
    pub titles: Option<&'a Titles>,
    pub page: usize,
}
/// 在同一张版面计算每行上下真实净空，跨栏重复的行只使用同一个来源下标。
pub(crate) fn gaps(ls: &[Item], rows: &[Slot]) -> Result<Gaps> {
    let records = rows
        .iter()
        .map(|r| {
            let l = &ls[r.i];
            (r.i, l.visual_row_id, r.b, r.h, l.restored_inline_cluster)
        })
        .collect();
    let result = docvortex_core::spatial::title_gaps(records)
        .ok_or_else(|| invalid("native title gap calculation rejected normalized geometry"))?;
    Ok(rows
        .iter()
        .zip(result)
        .map(|(r, (a, b))| (ls[r.i].source_index, [a, b]))
        .collect())
}
/// 相邻空隙取当前栏和所有同方向行中较小的那个，再按正文行高归一化。
fn spacing(ls: &[Item], rows: &[Slot], i: usize, h: f64, gaps: &Gaps) -> Size {
    let r = rows[i];
    let local = [
        rows.get(i.wrapping_sub(1))
            .map_or(0.5 * h, |a| a.gap(r, ls)),
        rows.get(i + 1).map_or(0.5 * h, |&b| r.gap(b, ls)),
    ];
    let pair = gaps.get(&ls[r.i].source_index).copied().unwrap_or_default();
    std::array::from_fn(|j| local[j].min(pair[j].unwrap_or(local[j])).max(0.) / h.max(0.1))
}
/// 短标题的后续正文可较远，普通非居中行则必须较紧密。
pub(crate) fn following(ls: &[Item], rows: &[Slot], i: usize, lane: &Lane, h: f64) -> bool {
    let Some(&b) = rows.get(i + 1) else {
        return false;
    };
    let a = rows[i];
    let w = lane.width();
    let related =
        geo::axis_overlap(a.b, b.b, 0, true) >= 0.35 || (a.b[0] - b.b[0]).abs() <= 0.75 * h;
    let limit = if (cx(a.b) - (lane.left + w * 0.5)).abs() <= 0.12 * w {
        1.5
    } else if a.width() <= 0.35 * w && (a.b[0] - lane.left).abs() <= 0.65 * h {
        1.25
    } else {
        0.75
    };
    ls[b.i].semantic_type.is_none()
        && related
        && (-0.25 * h..=limit * h).contains(&a.gap(b, ls))
        && (0.9..=1.2).contains(&(b.h / h))
        && b.width() / w >= 0.45
}
/// 连续三条小字号正文可支撑同一尺度的独立居中节标题。
fn compact(ls: &[Item], rows: &[Slot], i: usize, w: f64) -> bool {
    let Some(run) = rows.get(i..i + 4) else {
        return false;
    };
    let h = run[0].h;
    run.windows(2).all(|pair| {
        let (a, b) = (pair[0], pair[1]);
        ls[b.i].semantic_type.is_none()
            && (0.75..=1.25).contains(&(b.h / h))
            && b.width() / w >= 0.45
            && (-0.25 * h..=0.75 * h).contains(&a.gap(b, ls))
    })
}
/// 根据首页题名底部和后方首个短标题转长正文的位置推断前置信息区域。
pub(crate) fn front(
    ls: &[Item],
    lane: &Lane,
    h: f64,
    height: f64,
    bottom: Option<f64>,
) -> Option<f64> {
    let y = bottom?;
    let limit = (y + 2.5 * h).max(0.39 * height);
    let w = lane.width();
    for pair in lane.rows.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if a.b[1] > y
            && a.width() / w <= 0.35
            && b.width() / w >= 0.75
            && ((a.b[0] - lane.left).abs() <= 0.65 * h
                || (cx(a.b) - (lane.left + lane.right) * 0.5).abs() <= 0.12 * w)
            && (0.75..=1.35).contains(&(b.h / h))
            && a.gap(b, ls).max(0.) <= 1.5 * h
        {
            return Some(limit.min(a.b[1] - 0.1));
        }
    }
    Some(limit)
}
/// 同一视觉行的多段只有同时符合高度与字体要求才可以作为一组标题。
fn unify(ls: &mut [Item], rows: &[Slot], ids: &mut BTreeSet<usize>) {
    let mut groups = BTreeMap::<usize, Vec<usize>>::new();
    for (i, r) in rows.iter().enumerate() {
        if let Some(key) = ls[r.i].visual_row_id {
            groups.entry(key).or_default().push(i)
        }
    }
    for group in groups.values() {
        let Some(&n) = group
            .iter()
            .find(|&&i| ls[rows[i].i].semantic_type.as_deref() == Some("paragraph_title"))
        else {
            continue;
        };
        let a = rows[n];
        let valid = group.iter().all(|&i| {
            let b = rows[i];
            (0.75..=1.25).contains(&(b.h / a.h)) && ls[a.i].title_compatible(&ls[b.i])
        });
        for &i in group {
            let l = &mut ls[rows[i].i];
            if valid {
                l.semantic_type = Some("paragraph_title".into());
                ids.insert(i);
            } else if l.semantic_type.as_deref() == Some("paragraph_title") {
                l.semantic_type = None;
                ids.remove(&i);
            }
        }
    }
}
/// 延伸相同字体且紧邻的折行题名，不跨越已保护的正文和前序分组。
fn extend(ls: &mut [Item], lane: &Lane, h: f64, mut ids: BTreeSet<usize>) {
    let mut pending = ids.iter().copied().collect::<Vec<_>>();
    while let Some(i) = pending.pop() {
        let a = lane.rows[i];
        for j in [i.wrapping_sub(1), i + 1] {
            let Some(&b) = lane.rows.get(j) else { continue };
            let (x, y) = (&ls[a.i], &ls[b.i]);
            if ids.contains(&j)
                || y.semantic_type.is_some()
                || y.title_suppressed
                || y.paragraph_group.is_some()
                || !(0.75..=1.25).contains(&(b.h / a.h))
                || b.width() > 0.8 * lane.width()
            {
                continue;
            }
            if x.font_signature.is_some()
                && y.font_signature.is_some()
                && x.font_signature != y.font_signature
                || !x.title_compatible(y)
            {
                continue;
            }
            if (b.b[1] - a.b[3]).max(a.b[1] - b.b[3]).max(0.) > 0.65 * h
                || (cx(b.b) - cx(a.b)).abs() > 0.15 * lane.width()
                    && (a.b[0] - b.b[0]).abs() > 2. * h
            {
                continue;
            }
            ls[b.i].semantic_type = Some("paragraph_title".into());
            ids.insert(j);
            pending.push(j);
        }
    }
}
/// 保留前置信息中连成一组的文字，独立的疑似短标题回到未分类状态。
fn protect(ls: &mut [Item], lane: &Lane, p: &BodyStyle, boundary: f64) {
    let rows = lane
        .rows
        .iter()
        .filter(|r| {
            ls[r.i].semantic_type.as_deref() == Some("paragraph_title") && cy(r.b) <= boundary
        })
        .collect::<Vec<_>>();
    let mut connected = HashSet::new();
    for (i, a) in rows.iter().enumerate() {
        for b in &rows[i + 1..] {
            if lane.connects(a.row(ls), b.row(ls), p.regular_gap, &[], &[]) {
                connected.extend([a.i, b.i])
            }
        }
    }
    for r in rows {
        ls[r.i].semantic_type = connected.contains(&r.i).then(|| "text".into())
    }
}
/// 按物理顺序判断候选，前一个标题的字体会影响下一行能否一起晋升。
pub(crate) fn classify(ls: &mut [Item], lane: &Lane, p: &BodyStyle, ctx: &Context) {
    let sizes = lane
        .rows
        .iter()
        .filter(|r| r.width() >= 0.8 * lane.width())
        .filter_map(|r| ls[r.i].native_typographic_scale.filter(|v| *v != 0.))
        .collect::<Vec<_>>();
    let nominal = (sizes.len() >= 3).then(|| median(sizes));
    let mut ids = BTreeSet::new();
    let boundary = front(ls, lane, p.body_height, ctx.size[1], ctx.bottom);
    for (i, r) in lane.rows.iter().enumerate() {
        if select::candidate(ls, i, lane, p, ctx, nominal, boundary) {
            ls[r.i].semantic_type = Some("paragraph_title".into());
            ids.insert(i);
        }
    }
    unify(ls, &lane.rows, &mut ids);
    extend(ls, lane, p.body_height, ids);
    if let Some(edge) = boundary.filter(|_| ctx.preserve) {
        protect(ls, lane, p, edge)
    }
}
