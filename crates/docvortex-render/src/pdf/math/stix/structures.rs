//! 分数、根号、上下限、矩阵使用相同的区域度量，避免测量和最终位置不一致。
use super::*;
use scripts::correction;
use token::{bounds, variant};

/// 依次满足分式中心轴、字距和横线厚度。分母与分子的基线单独决定。
pub(super) fn fraction(node: El<'_>, parent: Style<'_>) -> Option<Area> {
    let mut style = parent;
    if node.attribute("displaystyle") != Some("true")
        && (style.frac || style.script || !style.display)
    {
        style.level = style.level.saturating_add(1);
    }
    let sub = Style {
        frac: true,
        display: false,
        script: false,
        ..style
    };
    let mut items = children(node);
    let num = layout(items.next()?, sub)?;
    let den = layout(items.next()?, sub)?;
    let bar_style = Style {
        level: style.level.saturating_sub(1),
        ..style
    };
    let t = bar_style.pt(C.fraction_rule_thickness());
    let t = match node.attribute("linethickness") {
        None => t,
        Some("thin") => t / 2.,
        Some("thick") => t * 2.,
        Some(s) => style.length(s),
    };
    let [up, down, gap1, gap2] = if style.display {
        [
            C.fraction_numerator_display_style_shift_up(),
            C.fraction_denominator_display_style_shift_down(),
            C.fraction_num_display_style_gap_min(),
            C.fraction_denom_display_style_gap_min(),
        ]
    } else {
        [
            C.fraction_numerator_shift_up(),
            C.fraction_denominator_shift_down(),
            C.fraction_numerator_gap_min(),
            C.fraction_denominator_gap_min(),
        ]
    }
    .map(|m| style.pt(m));
    let row = node.parent_element().is_some_and(|e| is_row(tag(e)));
    let axis = if row { parent } else { style }.pt(C.axis_height());
    let yn = -up.max(axis + gap1 - num.low + t / 2.);
    let yd = down.max(-axis + gap2 + den.high + t / 2.);
    let x = if row && let Some(prev) = node.prev_sibling_element() {
        style.space(if tag(prev) == "mfrac" { 2. } else { 3. })
    } else {
        0.
    };
    let w = num.right.max(den.right);
    let mut out = Area::new(0., x + w + style.space(3.), den.low - yd, num.high - yn);
    let xn = x + (w - num.width()) / 2.;
    let xd = x + (w - den.width()) / 2.;
    out.place(num, xn, yn);
    out.place(den, xd, yd);
    out.bar(x, -axis - t / 2., w, t);
    Some(out)
}
/// 根号选取足以覆盖被开方数的字形，并单独绘制与整体宽度匹配的顶线。
pub(super) fn root(node: El<'_>, style: Style<'_>) -> Option<Area> {
    let indexed = tag(node) == "mroot";
    let base = if indexed {
        layout(node.first_element_child()?, style)?
    } else {
        Area::row(node, style)?
    };
    let scale = style.scale();
    let radical = variant(
        FONT.glyph_index('√')?,
        true,
        (base.high - base.low) / scale,
        None,
    )?;
    let [left, _, low, high] = bounds(radical).map(|x| x * scale);
    let gap = style.pt(if style.display {
        C.radical_display_style_vertical_gap()
    } else {
        C.radical_vertical_gap()
    });
    let t = style.pt(C.radical_rule_thickness());
    let rise = f64::from(C.radical_degree_bottom_raise_percent()) / 100.;
    let (yr, yd) = if base.high > high - gap || base.low <= low + t {
        let dy = high - (base.high + gap + t);
        (dy, dy - low - (high - low) * rise)
    } else {
        (0., -high * rise)
    };
    let mut out = Area::new(left, 0., (low - yr).min(base.low), high - yr);
    let mut x = 0.;
    if indexed {
        let degree = layout(
            node.last_element_child()?,
            Style {
                level: style.level.saturating_add(2),
                ..style
            },
        )?;
        let start = style.pt(C.radical_kern_before_degree());
        let y = yd + degree.low;
        out.high = out.high.max(degree.high - y);
        x = start + degree.advance + style.pt(C.radical_kern_after_degree());
        out.place(degree, start, y);
    }
    out.marks.push(Mark {
        x,
        y: yr,
        ink: Ink::Glyph(radical, scale),
    });
    x += scale * f64::from(FONT.glyph_hor_advance(radical)?);
    let w = base.right + base.last().map_or(0., correction) * scale;
    out.right = x + w;
    out.advance = out.right;
    out.place(base, x, 0.);
    out.bar(x, yr - high, w, t);
    Some(out)
}
/// 单字符重音优先使用字体标出的锚点。
fn attachment(a: &Area, s: Style<'_>) -> Option<f64> {
    if a.marks.len() != 1 {
        return None;
    }
    MATH.glyph_info?
        .top_accent_attachments?
        .get(a.last()?)
        .map(|n| s.pt(n))
        .filter(|&x| x != 0.)
}
/// 上下限围绕底数居中，额外的水平偏移同时应用于三层内容。
pub(super) fn limits(node: El<'_>, style: Style<'_>) -> Option<Area> {
    let mut items = children(node);
    let base = layout(items.next()?, style)?;
    let both = tag(node) == "munderover";
    let mut offset = 0f64;
    let mut accents = Vec::new();
    for (i, n) in items.enumerate() {
        let top = tag(node) == "mover" || i == 1;
        let content = n.text().unwrap_or("");
        let same = top
            && matches!(
                content,
                "^" | "˙" | "ˆ" | "ˇ" | "~" | "´" | "\u{60}" | "¨" | "⃛" | "⃜" | "˘" | "¯" | "˚"
            );
        let single = tag(n) == "mo"
            && content.chars().count() == 1
            && (n.has_attribute("stretchy") || node.has_attribute("accent") || same);
        let sub = Style {
            level: if same
                || node.attribute(if top { "accent" } else { "accentunder" }) == Some("true")
                    && content != "→"
            {
                style.level
            } else {
                style.level.saturating_add(1)
            },
            script: !top,
            width: single.then(|| base.width()),
            ..style
        };
        let horizontal_line = top && tag(n) == "mo" && matches!(content, "―" | "‾");
        let child = if horizontal_line {
            let t = style.pt(C.overbar_rule_thickness());
            let mut area = Area::new(0., base.width(), -t / 2., t / 2.);
            area.bar(0., -t / 2., base.width(), t);
            area
        } else {
            layout(n, sub)?
        };
        let mut x = (base.width() - child.width()) / 2. - child.left;
        if !horizontal_line
            && base.marks.len() == 1
            && let Some(g) = base.last()
        {
            x += correction(g) * style.scale() * if top { 1. } else { -1. };
            if top && let Some(anchor) = attachment(&base, style) {
                x = anchor - attachment(&child, sub).unwrap_or(child.right / 2.);
            }
        }
        let y = if top {
            -base.high - style.pt(C.overbar_vertical_gap()) + child.low
        } else {
            -base.low + style.pt(C.underbar_vertical_gap()) + child.high
        };
        offset = offset.max(-x);
        accents.push((child, top, x, y, same));
    }
    let mut out = Area::new(offset + base.left, offset + base.right, base.low, base.high);
    let advance = offset + base.advance;
    let base_glyph = base.last();
    out.place(base, offset, 0.);
    for (child, top, x, y, same) in accents {
        if top {
            out.high = child.high - y;
            if !same && !both {
                out.accent = Some(advance)
            }
        } else {
            out.low = child.low - y
        }
        out.left = out
            .left
            .min(x + offset + if both { 0. } else { child.left });
        out.right = out.right.max(x + offset + child.right);
        out.place(child, x + offset, y);
    }
    // 最后绘制的是修饰符，根号顶线和后续脚本的斜体修正仍取底数。
    out.base_glyph = base_glyph;
    out.advance = if tag(node) == "mover" && out.accent.is_none() {
        advance
    } else {
        out.right
    };
    Some(out)
}

/// 为矩阵和多行对齐环境分别计算各行基线、各列可用宽度及单元格对齐。
pub(super) fn table(node: El<'_>, s: Style<'_>) -> Option<Area> {
    let spacing = |attr: &str, default: &str| {
        let mut values: Vec<_> = node
            .attribute(attr)
            .unwrap_or(default)
            .split_whitespace()
            .map(|v| s.length(v))
            .collect();
        if values.is_empty() {
            values.push(s.length("0.3em"))
        }
        values
    };
    let rspace = spacing("rowspacing", if s.multiline { "3pt" } else { "0.3em" });
    let cspace = spacing(
        "columnspacing",
        if s.multiline { "0em 0.3em" } else { "0.3em" },
    );
    let mut rows = vec![];
    let mut widths = Vec::<f64>::new();
    let mut height = 0.;
    for (i, row) in children(node).enumerate() {
        let mut cells = vec![];
        let mut h = f64::NEG_INFINITY;
        let mut d = f64::INFINITY;
        if i > 0 {
            height += rspace[(i - 1) % rspace.len()]
        }
        let align: Vec<_> = row
            .attribute("columnalign")
            .or_else(|| node.attribute("columnalign"))
            .unwrap_or("center")
            .split_whitespace()
            .collect();
        for (j, cell) in children(row).enumerate() {
            // 只有对齐环境自身采用三磅行距，单元格内的矩阵按字体的默认矩阵间隔排版。
            let item = layout(
                cell,
                Style {
                    multiline: false,
                    ..s
                },
            )?;
            let how = cell
                .attribute("columnalign")
                .or_else(|| align.get(j).or_else(|| align.last()).copied())
                .unwrap_or("center");
            if widths.len() == j {
                widths.push(0.)
            }
            widths[j] = widths[j].max(item.right);
            h = h.max(item.high);
            d = d.min(item.low);
            cells.push((item, how));
        }
        if cells.is_empty() {
            return None;
        }
        rows.push((cells, height + h));
        height += h - d;
    }
    let width = widths
        .iter()
        .enumerate()
        .map(|(i, &w)| {
            if i == 0 {
                w
            } else {
                w + cspace[(i - 1) % cspace.len()]
            }
        })
        .sum();
    let top = -height / 2. - s.pt(C.axis_height());
    let mut out = Area::new(0., width, -top - height, -top);
    for (cells, baseline) in rows {
        let mut x = 0.;
        for (i, (item, how)) in cells.into_iter().enumerate() {
            let rest = widths[i] - item.width();
            let dx = match how {
                "right" => rest,
                "center" => rest / 2.,
                _ => 0.,
            };
            out.place(item, x + dx, baseline + top);
            x += widths[i] + cspace[i % cspace.len()];
        }
    }
    Some(out)
}
