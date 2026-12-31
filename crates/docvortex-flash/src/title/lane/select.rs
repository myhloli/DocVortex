//! 组合原型、局部字体、几何和邻行证据，保留标题与正文相互排斥的原始判定顺序。
use super::*;
/// 图形上方独立居中且正文与题名字体不同的大行可以作为标题。
fn independent(r: lines::Row, different: bool, lane: &Lane, h: f64, boxes: &[Box4]) -> bool {
    !r.line.caption_start
        && r.h >= 1.3 * h
        && different
        && (cx(r.b) - (lane.left + lane.right) * 0.5).abs() <= 0.08 * lane.width()
        && r.width() <= 0.9 * lane.width()
        && boxes.iter().any(|&v| {
            (0.5 * h..=3. * h).contains(&(v[1] - r.b[3]))
                && geo::axis_overlap(r.b, v, 0, true) >= 0.65
                && (cx(r.b) - cx(v)).abs() <= 0.08 * (v[2] - v[0])
        })
}
/// 对单个候选给出最终晋升决定，同时冻结正文行首编号对后续组段的影响。
pub(super) fn candidate(
    ls: &mut [Item],
    i: usize,
    lane: &Lane,
    p: &BodyStyle,
    ctx: &Context,
    nominal: Option<f64>,
    boundary: Option<f64>,
) -> bool {
    let rows = &lane.rows;
    let w = lane.width();
    let h = p.body_height;
    let [pw, ph] = ctx.size;
    let r = rows[i];
    let b = r.b;
    let l = &ls[r.i];
    if l.semantic_type.is_some()
        || ctx.suppressed.contains(&l.source_index)
        || !(0.07 * ph..=0.93 * ph).contains(&cy(b))
    {
        return false;
    }
    let front = boundary.is_some_and(|y| cy(b) <= y);
    if front && !ctx.preserve
        || ctx
            .bottom
            .is_some_and(|y| y <= 0.6 * ph && cy(b) >= 0.84 * ph)
    {
        return false;
    }
    let (found, conflict) = prototype::evaluate(r.row(ls), lane, ctx.body, ctx.titles);
    let known = found.is_some();
    let nearby = near(b, ctx.boxes, h);
    let different = l.font_signature.is_some()
        && p.body_font.is_some()
        && !shared(&l.font_signature, &p.body_font);
    if inside(b, ctx.boxes)
        || nearby && !known && !independent(r.row(ls), different, lane, h, ctx.boxes)
    {
        return false;
    }
    let regular = l.regular(ctx.body);
    let doc_body = regular && ctx.body.is_some_and(|d| r.h >= 0.9 * d.body_height);
    let mut base = if p.body_row_count < 3 {
        ctx.body.map_or(h, |v| v.body_height)
    } else {
        h
    };
    if doc_body {
        base = base.max(ctx.body.unwrap().body_height)
    }
    let ratio = r.h / base;
    let wr = r.width() / w;
    let offset = (cx(b) - (lane.left + lane.right) * 0.5).abs();
    let centered = offset <= 0.12 * w;
    let left = (b[0] - lane.left).abs() <= 0.65 * h;
    if l.median_glyph_width.is_some_and(|v| r.width() <= 1.25 * v) && ratio < 1.18 {
        return false;
    }
    let style = !regular && different && l.font_coverage >= 0.75;
    let weak = !regular && different && (0.5..0.75).contains(&l.font_coverage);
    let support = l
        .font_signature
        .as_ref()
        .and_then(|s| p.style_support.get(s))
        .copied()
        .unwrap_or(1.);
    let heavy = p
        .body_weight
        .zip(l.dominant_font_weight)
        .is_some_and(|(x, y)| y >= (x + 100.).max(1.15 * x));
    let [above, below] = spacing(ls, rows, i, h, ctx.gaps);
    let normal = p.regular_gap / h.max(0.1);
    let (extra, after) = ((above - normal).max(0.), (below - normal).max(0.));
    if l.visual_row_id.is_some()
        && rows.iter().any(|s| {
            s.i != r.i && ls[s.i].visual_row_id == l.visual_row_id && !l.title_compatible(&ls[s.i])
        })
    {
        return false;
    }
    let next = rows.get(i + 1);
    if l.font_coverage < 0.95
        && r.width() >= 0.85 * w
        && (0.85..=1.15).contains(&(r.h / h))
        && next.is_some_and(|&t| {
            ls[t.i].semantic_type.is_none()
                && (0.8..=1.2).contains(&(t.h / h))
                && r.gap(t, ls) <= p.regular_gap + 0.25 * h
        })
    {
        return false;
    }
    if i > 0
        && ls[rows[i - 1].i].semantic_type.as_deref() == Some("paragraph_title")
        && wr >= 0.85
        && above < 1.
        && !ls[rows[i - 1].i].title_compatible(l)
    {
        return false;
    }
    if continuation::continues(ls, rows, i, w, p) {
        return false;
    }
    let body_follows = following(ls, rows, i, lane, h);
    let transition = weak && left && wr <= 0.65 && above >= 0.1 && below >= 0.2 && body_follows;
    let small = ratio < 0.9
        && centered
        && wr <= 0.7
        && above >= 0.35
        && below >= 0.2
        && (ctx.page != 0 || style || heavy || known)
        && compact(ls, rows, i, w);
    let typical = ctx
        .body
        .is_some_and(|d| (0.9..=1.1).contains(&(r.h / d.body_height)));
    if typical && !known && (!centered || wr >= 0.75) && !heavy && extra < 0.1 && after < 0.1 {
        return false;
    }
    if !known && conflict && ctx.body.is_some_and(|d| r.h <= 1.18 * d.body_height) && !heavy {
        return false;
    }
    if !heavy && continuation::sentences(ls, rows, i, w, p) {
        return false;
    }
    let full = wr >= 0.88
        && !(heavy || style || transition)
        && ratio < 1.3
        && (nominal
            .zip(l.native_typographic_scale)
            .is_some_and(|(a, b)| a != 0. && b != 0. && (b / a - 1.).abs() < 0.03)
            || l.starts_lowercase
            || next.is_some_and(|r| {
                ls[r.i].starts_lowercase && (r.b[0] - lane.left).abs() <= 0.75 * h
            }) && !l.paragraph_terminal);
    let promote = known
        && (wr <= 0.9 || r.width() / pw.max(0.1) <= 0.8)
        && (centered || left)
        && (ctx.body.is_some_and(|d| r.h >= 1.18 * d.body_height)
            || nearby
            || body_follows && extra >= 0.1
            || extra >= 0.35);
    if doc_body && wr >= 0.8 && !heavy && ratio < 1.18 {
        return false;
    }
    let inline = ctx.body.is_some_and(|d| r.h <= 1.15 * d.body_height)
        && continuation::inline(ls, rows, i, w, p);
    if promote && !inline && !full {
        return true;
    }
    if typical && !known && centered && !body_follows && !small
        || ratio < 0.9 && !front && !body_follows && !small
        || wr >= 0.9 && ratio < 1.15 && !(style && above >= 0.65)
    {
        return false;
    }
    let mut score = 0.;
    if style || transition {
        score += 2.;
        if transition || support <= 0.2 {
            score += 0.75
        }
    }
    if heavy {
        score += 1.
    }
    if ratio >= 1.18 {
        score += 2.
    } else if ratio <= 0.9 && centered {
        score += 0.75
    }
    if wr <= 0.78 {
        score += 0.75
    }
    if centered && wr <= 0.85 {
        score += 1.25
    }
    if above >= 0.65 {
        score += 1.25
    } else if above >= 0.35 {
        score += 0.5
    }
    if below >= 0.35 {
        score += 0.75
    }
    if left {
        score += 0.25
    }
    let structural = (0.75..=1.15).contains(&ratio)
        && offset <= 0.05 * w
        && wr <= 0.7
        && !front
        && !(ctx.page == 0 && cy(b) <= 0.2 * ph)
        && (0.35..=1.5).contains(&above)
        && (0.2..=1.5).contains(&below)
        && body_follows
        && !continuation::field(ls, rows, i, w, h);
    let strong = ratio >= 1.18 || style || transition || heavy || structural || small;
    score >= 4.
        && (above >= 0.35 || transition)
        && strong
        && !continuation::inline(ls, rows, i, w, p)
        && !full
}
