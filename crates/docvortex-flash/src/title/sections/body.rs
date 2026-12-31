//! 正文字号的标题缺乏尺度差异，必须同时验证字体切换、栏对齐与邻行支持。
use super::*;
impl Plane {
    /// 对当前方向的未决行独立推断栏，后续分类只读行号，避免借用阻止角色写回。
    fn lanes(&self, ls: &[Item]) -> Vec<Lane> {
        let rows = self.rows.iter().map(|r| r.row(ls)).collect::<Vec<_>>();
        let h = median(rows.iter().map(|r| r.h).collect());
        lines::lanes::infer(&rows, self.w, h, true)
            .into_iter()
            .map(Lane::from)
            .collect()
    }
}
/// 前后同族、中间切换字体且下行正文重新缩进时，以紧密的三行恢复短标题。
pub(crate) fn reset(ls: &mut [Item], size: Size, boxes: &[Box4], d: Option<&Body>) {
    if d.is_none() {
        return;
    }
    for p in planes(ls, size, boxes, false) {
        if p.rows.len() < 3 {
            continue;
        }
        for mut lane in p.lanes(ls) {
            lane.rows.sort_by(|a, b| a.row(ls).cmp(&b.row(ls)));
            let w = (lane.right - lane.left).max(0.1);
            for triple in lane.rows.windows(3) {
                if triple.iter().any(|r| {
                    let l = &ls[r.i];
                    l.semantic_type.is_some()
                        || l.font_signature.is_none()
                        || l.font_coverage < 0.65
                }) {
                    continue;
                }
                let (a, b, c) = (triple[0], triple[1], triple[2]);
                let h = a.h.max(b.h).max(c.h);
                if ls[a.i].same_family(&ls[c.i])
                    && !ls[b.i].same_family(&ls[a.i])
                    && a.width() <= 0.45 * w
                    && (0.2 * w..=0.65 * w).contains(&b.width())
                    && c.width() >= 0.75 * w
                    && (b.b[0] - lane.left).abs() <= 0.75 * h
                    && (0.75 * h..=3. * h).contains(&(c.b[0] - b.b[0]))
                    && (0.85..=1.15).contains(&(b.h / (0.5 * (a.h + c.h)).max(0.1)))
                    && (-0.25 * h..=0.5 * h).contains(&a.gap(b, ls))
                    && (-0.25 * h..=0.5 * h).contains(&b.gap(c, ls))
                    && !inside(b.b, &p.boxes)
                {
                    ls[b.i].semantic_type = Some("paragraph_title".into());
                    ls[b.i].structural_title = true
                }
            }
        }
    }
}
/// 连续三行必须保持正常行距与左对齐。同时返回是否存在跨越至少四分之三栏宽的正文行。
fn supporting(p: &Plane, r: Slot, h: f64, ls: &[Item], by: &HashMap<i64, &Lane>) -> Option<bool> {
    let mut y = r.b[1];
    let mut full = false;
    let mut count = 0;
    for &s in &p.rows {
        if r.i == s.i
            || s.b[1] <= r.b[1] + 0.4 * h
            || !(r.b[0] - 0.75 * h..=r.b[0] + 1.5 * h).contains(&s.b[0])
            || s.b[1] - y < 0.5 * h
        {
            continue;
        }
        if s.b[1] - y > 1.8 * h || !(0.9..=1.1).contains(&(s.h / h)) {
            break;
        }
        let lane = by.get(&ls[s.i].source_index)?;
        full |= s.width() >= 0.75 * (lane.right - lane.left).max(0.1);
        y = s.b[1];
        count += 1;
        if count == 3 {
            return Some(full);
        }
    }
    None
}
/// 前一条同字体宽行若尚未结束，短行优先按它的尾行处理。
fn is_tail(lane: &Lane, ls: &[Item], r: Slot, w: f64, h: f64) -> bool {
    let mut best = None::<Slot>;
    for &s in &lane.rows {
        if s.b[1] < r.b[1]
            && ls[s.i].font_signature == ls[r.i].font_signature
            && s.width() >= 0.75 * w
            && best.is_none_or(|v| v.b[1] < s.b[1])
        {
            best = Some(s)
        }
    }
    best.is_some_and(|v| r.b[1] - v.b[3] <= 0.5 * h && !ls[v.i].paragraph_terminal)
}
/// 由真实栏间距筛选正文等高标题，并要求页面存在可互相验证的同式标题。
pub(crate) fn regular(ls: &mut [Item], size: Size, boxes: &[Box4], d: Option<&Body>) -> Result<()> {
    let Some(h) = d.map(|v| v.body_height).filter(|&v| v > 0.) else {
        return Ok(());
    };
    for p in planes(ls, size, boxes, true) {
        if p.rows.len() < 8 {
            continue;
        }
        let mut lanes = p.lanes(ls);
        let mut gaps = vec![];
        for lane in &mut lanes {
            gaps.push(lane.gaps(ls)?.0)
        }
        let mut by = HashMap::new();
        for lane in &lanes {
            for s in &lane.rows {
                by.insert(ls[s.i].source_index, lane);
            }
        }
        if by.is_empty() {
            continue;
        }
        let typical = median(gaps);
        let physical = lane::gaps(ls, &p.rows)?;
        let mut candidates = vec![];
        for &r in &p.rows {
            let key = ls[r.i].source_index;
            let Some(lane) = by.get(&key) else { continue };
            let w = (lane.right - lane.left).max(0.1);
            if !(0.9..=1.1).contains(&(r.h / h))
                || r.width() > 0.22 * w
                || (r.b[0] - lane.left).abs() > 0.75 * h
                || is_tail(lane, ls, r, w, h)
                || inside(r.b, &p.boxes)
            {
                continue;
            }
            let Some(full) = supporting(&p, r, h, ls, &by) else {
                continue;
            };
            let above = physical.get(&key).and_then(|v| v[0]);
            if above.is_some_and(|v| v <= 0.25 * h) {
                continue;
            }
            if full || above.map_or(r.b[1] <= 0.2 * p.h, |v| v - typical >= 0.75 * h) {
                candidates.push(r)
            }
        }
        for r in &candidates {
            if candidates
                .iter()
                .filter(|s| {
                    (s.b[0] - r.b[0]).abs() <= h
                        && (0.9..=1.1).contains(&(s.h / r.h))
                        && ls[r.i].title_compatible(&ls[s.i])
                })
                .nth(1)
                .is_some()
            {
                ls[r.i].semantic_type = Some("paragraph_title".into())
            }
        }
    }
    Ok(())
}
