//! 跨栏候选与局部正文相互核验，只在相应栏的文字身份发生变化时重算正文模型。
use super::*;
/// 每个阶段独立缓存栏的正文分布，标题切换会改变相应栏的正文样本。
struct Cache(Vec<Option<BodyStyle>>);
impl Cache {
    /// 有效高度与行几何在单次判定中不变。
    fn new(lanes: &[Lane]) -> Self {
        Self(vec![None; lanes.len()])
    }
    /// 调用者已经按物理位置排好行，可直接缓存排序后的字号统计。
    fn profile(&mut self, index: usize, lane: &mut Lane, ls: &[Item]) -> Result<&BodyStyle> {
        if self.0[index].is_none() {
            self.0[index] = Some(lane.profile(ls)?)
        }
        Ok(self.0[index].as_ref().unwrap())
    }
    /// 被多个栏共享的行一旦获得角色，需要同时清空所有相关栏的统计。
    fn invalidate(&mut self, lanes: &[Lane], index: usize) {
        for (l, slot) in lanes.iter().zip(&mut self.0) {
            if slot.is_some() && l.rows.iter().any(|r| r.i == index) {
                *slot = None
            }
        }
    }
}
/// 居中小标题与斜体节标题都要由上下正文确认，字形与留白门槛分别计算。
fn supported(
    ls: &[Item],
    r: Slot,
    lane: &Lane,
    p: &BodyStyle,
    ctx: &lane::Context,
    italic: bool,
) -> bool {
    let l = &ls[r.i];
    let em = p.body_height;
    let w = lane.width();
    if italic {
        if p.body_font.is_none()
            || l.font_signature == p.body_font
            || l.font_coverage < 0.75
            || r.width() > 0.9 * w
            || (r.b[0] - lane.left).abs() > 2. * em
            || !(0.8..=1.35).contains(&(r.h / em.max(0.1)))
            || ctx.bottom.is_some_and(|y| r.b[1] <= y + 2. * em)
        {
            return false;
        }
    } else {
        if !(0.08 * w..=0.7 * w).contains(&r.width())
            || (cx(r.b) - 0.5 * (lane.left + lane.right)).abs() > 0.05 * w
            || !(0.75..=1.3).contains(&(r.h / em.max(0.1)))
        {
            return false;
        }
        let normal = l.font_coverage >= 0.75 && shared(&l.font_signature, &p.body_font);
        let heavy = p
            .body_weight
            .zip(l.dominant_font_weight)
            .is_some_and(|(x, y)| y >= (x + 100.).max(1.15 * x));
        if ctx.page == 0 && r.h < 0.9 * em && normal && !heavy
            || ctx.bottom.is_some_and(|y| r.b[1] <= y + em)
        {
            return false;
        }
    }
    if inside(r.b, ctx.boxes) || near(r.b, ctx.boxes, em) {
        return false;
    }
    let body = lane.rows.iter().copied().filter(|s| {
        s.i != r.i
            && ls[s.i].semantic_type.is_none()
            && if italic {
                ls[s.i].font_signature == p.body_font && s.width() >= 0.45 * w
            } else {
                s.width() >= 0.5 * w && (0.75..=1.3).contains(&(s.h / em.max(0.1)))
            }
    });
    let Some(prev) = body
        .clone()
        .rev()
        .filter(|s| cy(s.b) < cy(r.b))
        .max_by(|a, b| cy(a.b).total_cmp(&cy(b.b)))
    else {
        return false;
    };
    let mut after = body.filter(|s| cy(s.b) > cy(r.b)).collect::<Vec<_>>();
    after.sort_by(|a, b| cy(a.b).total_cmp(&cy(b.b)));
    let Some(next) = after.first() else {
        return false;
    };
    let (a, b) = (r.b[1] - prev.b[3], next.b[1] - r.b[3]);
    if italic {
        a >= 0.35 * em && (-0.1 * em..=3. * em).contains(&b)
    } else {
        after.len() >= 3
            && after[..3]
                .windows(2)
                .all(|pair| pair[0].gap(pair[1], ls) <= p.regular_gap + 0.75 * em)
            && a >= 0.3 * em
            && b >= -0.1 * em
            && a.max(b) >= p.regular_gap + 0.2 * em
    }
}
/// 居中节标题寻找中心最近的栏，斜体标题优先匹配左边界。
pub(super) fn select(
    ls: &mut [Item],
    rows: &[Slot],
    lanes: &mut [Lane],
    ctx: &lane::Context,
    italic: bool,
) -> Result<()> {
    let [w, h] = ctx.size;
    let mut cache = Cache::new(lanes);
    for &r in rows {
        let l = &ls[r.i];
        if l.semantic_type.is_some() || !(0.07 * h..=0.93 * h).contains(&cy(r.b)) {
            continue;
        }
        if italic {
            if l.font_signature.as_ref().is_none_or(|v| v.1 & 64 == 0) || l.regular(ctx.body) {
                continue;
            }
        } else if l.title_suppressed {
            continue;
        }
        let distance = |lane: &Lane| {
            if italic {
                (r.b[0] - lane.left).abs()
            } else {
                (cx(r.b) - 0.5 * (lane.left + lane.right)).abs()
            }
        };
        let Some((n, lane)) = lanes
            .iter_mut()
            .enumerate()
            .filter(|(_, v)| {
                !v.span
                    && v.rows.len() >= 5
                    && v.right - v.left >= 0.2 * w
                    && (v.left..=v.right).contains(&cx(r.b))
            })
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
        else {
            continue;
        };
        let p = cache.profile(n, lane, ls)?;
        if supported(ls, r, lane, p, ctx, italic) {
            ls[r.i].semantic_type = Some("paragraph_title".into());
            cache.invalidate(lanes, r.i)
        }
    }
    Ok(())
}
/// 字号一致、两行之间几乎无净空、与标题同中心的长首行可以比续行更宽。
fn continuation(a: Slot, b: Slot) -> bool {
    let em = a.h.max(b.h).max(0.1);
    let wr = b.width() / a.width().max(0.1);
    (0.25..=2.).contains(&wr)
        || wr > 2.
            && wr <= 2.5
            && cy(b.b) < cy(a.b)
            && (-0.1 * em..=0.15 * em).contains(&(a.b[1] - b.b[3]))
            && geo::axis_overlap(a.b, b.b, 0, true) >= 0.8
            && (cx(a.b) - cx(b.b)).abs() <= 0.5 * em
}
/// 每次匹配一对相邻题名后从头扫描，使新接入的成员也能提供后续证据。
pub(super) fn extend(ls: &mut [Item], rows: &[Slot]) {
    'next: loop {
        for &a in rows {
            let x = &ls[a.i];
            if !heading(x) || x.explicit_section_title || x.paragraph_terminal {
                continue;
            }
            for &b in rows {
                let y = &ls[b.i];
                if y.semantic_type.is_some()
                    || y.title_suppressed
                    || y.paragraph_group.is_some()
                    || y.paragraph_terminal
                    || !(0.85..=1.2).contains(&(b.h / a.h.max(0.1)))
                    || !continuation(a, b)
                {
                    continue;
                }
                if x.font_signature.is_some()
                    && y.font_signature.is_some()
                    && x.font_signature != y.font_signature
                    || gap(a.b, b.b) > 0.35 * a.h.max(b.h)
                {
                    continue;
                }
                if geo::axis_overlap(a.b, b.b, 0, true) < 0.2 && (b.b[0] - a.b[0]).abs() > 2. * a.h
                {
                    continue;
                }
                ls[b.i].semantic_type = Some("paragraph_title".into());
                continue 'next;
            }
        }
        break;
    }
}
/// 首页悬挂缩进的连续整行正文不应成为两条标题。
pub(super) fn hanging(ls: &mut [Item], lanes: &[Lane], em: f64) {
    for lane in lanes {
        for pair in lane.rows.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (x, y) = (&ls[a.i], &ls[b.i]);
            if !heading(x)
                || !heading(y)
                || x.font_coverage < 0.75
                || y.font_coverage < 0.75
                || !x.same_family(y)
            {
                continue;
            }
            let h = a.h.max(b.h);
            if h <= 1.1 * em
                && a.h.min(b.h) >= 0.85 * h
                && a.width() >= 0.9 * lane.width()
                && a.b[0] - lane.left >= 0.75 * h
                && (b.b[0] - lane.left).abs() <= 0.5 * h
                && (-0.25 * h..=0.5 * h).contains(&a.gap(b, ls))
            {
                for i in [a.i, b.i] {
                    ls[i].semantic_type = None;
                    ls[i].title_suppressed = true
                }
            }
        }
    }
}
/// 候选行与上方最近长行字号和字体相同、相距过近时，按整页及所在栏两个层次检查是否是续行。
pub(super) fn demote(ls: &mut [Item], rows: &[Slot], lanes: &mut [Lane]) -> Result<()> {
    let mut cache = Cache::new(lanes);
    for &r in rows {
        let l = &ls[r.i];
        if !heading(l) {
            continue;
        }
        let before = rows
            .iter()
            .rev()
            .filter(|s| s.i != r.i && ls[s.i].semantic_type.is_none() && cy(s.b) < cy(r.b));
        let matches = |s: &Slot| family(l, &ls[s.i]) && (0.9..=1.1).contains(&(r.h / s.h.max(0.1)));
        if let Some(a) = before
            .clone()
            .filter(|s| ls[s.i].angle == l.angle && (s.b[0] - r.b[0]).abs() <= r.h)
            .max_by(|a, b| cy(a.b).total_cmp(&cy(b.b)))
            && matches(a)
            && r.b[1] - a.b[3] <= 0.2 * r.h.max(a.h)
            && (r.b[0] - a.b[0]).abs() <= 0.75 * r.h.max(a.h)
            && a.width() >= 2. * r.width()
        {
            ls[r.i].semantic_type = None;
            cache.invalidate(lanes, r.i);
            continue;
        }
        let distance = |v: &Lane| (cx(r.b) - 0.5 * (v.left + v.right)).abs();
        let Some((n, lane)) = lanes
            .iter_mut()
            .enumerate()
            .filter(|(_, v)| !v.span && v.rows.len() >= 4 && (v.left..=v.right).contains(&cx(r.b)))
            .min_by(|a, b| distance(a.1).total_cmp(&distance(b.1)))
        else {
            continue;
        };
        let p = cache.profile(n, lane, ls)?;
        if r.width() > 0.55 * lane.width() {
            continue;
        }
        let Some(a) = before
            .filter(|s| (lane.left..=lane.right).contains(&cx(s.b)))
            .max_by(|a, b| cy(a.b).total_cmp(&cy(b.b)))
        else {
            continue;
        };
        if !matches(a) || a.width() < 0.5 * lane.width() {
            continue;
        }
        let mut limit = 0.15 * r.h.max(a.h);
        if terminal(l) {
            limit = limit.max(p.regular_gap + 0.35 * p.body_height)
        }
        if r.b[1] - a.b[3] <= limit && (r.b[0] - lane.left).abs() <= 1f64.max(0.75 * r.h) {
            ls[r.i].semantic_type = None;
            cache.invalidate(lanes, r.i)
        }
    }
    Ok(())
}
