//! 用 OpenType MATH 角点字距、斜体修正、最小间隔及基线偏移摆放上下标。
use super::*;
use token::bounds;
use ttf_parser::math::Kern;
#[derive(Default)]
struct Offset {
    x: f64,
    y: f64,
    advance: f64,
}

/// 按修正高度选取该角度的字距。
fn kern(table: &Option<Kern<'_>>, height: f64) -> f64 {
    let Some(k) = table else { return 0. };
    let index = (0..k.count())
        .find(|&i| k.height(i).is_some_and(|h| value(h) > height))
        .unwrap_or(k.count());
    k.kern(index).map_or(0., value)
}
/// 取两个高度上互补角点字距之和的较小值。
fn adjust(a: GlyphId, b: GlyphId, up: bool, shift: f64) -> f64 {
    let Some(t) = MATH.glyph_info.and_then(|info| info.kern_infos) else {
        return 0.;
    };
    let first = t.get(a);
    let second = t.get(b);
    let ratio = f64::from(C.script_percent_scale_down()) / 100.;
    let (u, v, h1, h2) = if up {
        (
            first.and_then(|x| x.top_right),
            second.and_then(|x| x.bottom_left),
            shift + bounds(b)[2] * ratio,
            bounds(a)[3] - shift,
        )
    } else {
        (
            first.and_then(|x| x.bottom_right),
            second.and_then(|x| x.top_left),
            bounds(a)[2] - shift + bounds(b)[3] * ratio,
            shift,
        )
    };
    (kern(&u, h1) + kern(&v, h1)).min(kern(&u, h2) + kern(&v, h2))
}
/// 斜体修正使用底数字体的内部单位。
pub(super) fn correction(g: GlyphId) -> f64 {
    MATH.glyph_info
        .and_then(|t| t.italic_corrections)
        .and_then(|t| t.get(g))
        .map_or(0., value)
}
/// 确定单个脚本的位置，展示型大运算符的上下限按中心放置。
fn offset(
    base: &Area,
    sub: &Area,
    base_el: El<'_>,
    script: El<'_>,
    style: Style<'_>,
    up: bool,
) -> Offset {
    if base.movable && style.display {
        return Offset {
            x: -(base.width() + sub.width()) / 2.,
            y: if up {
                -base.high - style.pt(C.upper_limit_gap_min()) + sub.low
            } else {
                -base.low + style.pt(C.lower_limit_gap_min()) + sub.high
            },
            advance: 0.,
        };
    }
    let scale = style.scale();
    let mut x = if base.movable { -base.after } else { 0. };
    if let Some(a) = base.last()
        && up != base.integral
    {
        x += correction(a) * scale * if up { 1. } else { -1. }
    }
    let first = sub.first();
    let simple = matches!(tag(base_el), "mi" | "mn") || base.accent.is_some();
    let top = value(C.superscript_shift_up());
    let down = value(C.subscript_shift_down());
    let mut shift = if up {
        top.max(first.map_or(0., |id| -bounds(id)[2] + value(C.superscript_bottom_min())))
            .max(base.high / scale - value(C.superscript_baseline_drop_max()))
    } else if simple {
        down
    } else {
        down.max(first.map_or(0., |id| bounds(id)[3] - value(C.subscript_top_max())))
            .max(value(C.subscript_baseline_drop_min()) - base.low / scale)
    };
    if let (Some(a), Some(b)) = (base.last(), first) {
        if up && matches!(tag(script), "mi" | "mn") {
            let extended = MATH
                .glyph_info
                .and_then(|t| t.extended_shapes)
                .is_some_and(|c| c.contains(a));
            shift = if extended {
                bounds(a)[3] - top / 2.
            } else {
                top
            };
            x += adjust(a, b, true, shift) * scale;
        } else if !up {
            x += adjust(a, b, false, down) * scale
        }
    }
    let extra =
        if up && tag(base_el) == "mi" && base_el.text().unwrap_or("").chars().nth(1).is_some() {
            style.space(2.)
        } else {
            0.
        };
    Offset {
        x,
        y: if up { -shift * scale } else { shift * scale },
        advance: x + if up { sub.right + extra } else { sub.advance },
    }
}
/// 如果上下脚本的净空过小，将两侧等量外移，保持公式轴线。
pub(super) fn apply(node: El<'_>, style: Style<'_>) -> Option<Area> {
    let mut it = children(node);
    let base_el = it.next()?;
    let base = layout(base_el, style)?;
    let script_style = Style {
        script: true,
        level: style.level.saturating_add(1),
        ..style
    };
    let x = base.advance;
    let part = |el: El<'_>, up: bool| {
        let sub = layout(el, script_style)?;
        let pos = offset(&base, &sub, base_el, el, style, up);
        Some((sub, pos))
    };
    let mut out = if matches!(tag(node), "msubsup" | "munderover") {
        let (lower, mut lo) = part(it.next()?, false)?;
        let (upper, mut hi) = part(it.next()?, true)?;
        let gap = lo.y - lower.high - hi.y + upper.low;
        let extra = (style.pt(C.sub_superscript_gap_min()) - gap).max(0.) / 2.;
        lo.y += extra;
        hi.y -= extra;
        let mut a = Area::new(
            base.left,
            x + lo.advance.max(hi.advance),
            (-base.low).min(-lo.y + lower.low),
            base.high.max(-hi.y + upper.high),
        );
        a.place(base, 0., 0.);
        a.place(lower, x + lo.x, lo.y);
        a.place(upper, x + hi.x, hi.y);
        a
    } else {
        let up = matches!(tag(node), "msup" | "mover");
        let x = if up { x } else { base.accent.unwrap_or(x) };
        let (child, p) = part(it.next()?, up)?;
        let mut a = Area::new(
            base.left.min(x + p.x + child.left),
            base.right.max(x + p.advance).max(x + p.x + child.right),
            base.low.min(child.low - p.y),
            base.high.max(child.high - p.y),
        );
        a.place(base, 0., 0.);
        a.place(child, x + p.x, p.y);
        a
    };
    out.advance = out.right;
    Some(out)
}
