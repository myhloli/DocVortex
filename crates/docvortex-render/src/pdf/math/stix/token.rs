//! 运算符字典和数学字形选取。测量与绘制始终使用同一变体。
use super::*;

/// 识别可替换的脚本字形。
fn glyph(c: char, style: Style<'_>, italic: bool) -> Option<GlyphId> {
    let styled = match style.variant {
        "normal" => c,
        "italic" => *DATA.italic.get(&c).unwrap_or(&c),
        "" if italic => *DATA.italic.get(&c).unwrap_or(&c),
        "" => c,
        other => {
            let name = match other {
                "double-struck" => "double",
                "sans-serif" => "sans",
                "monospace" => "mono",
                "bold" if italic => "bold-italic",
                x => x,
            };
            *DATA.variants.get(name)?.get(&c).unwrap_or(&c)
        }
    };
    let id = FONT.glyph_index(styled)?;
    Some(if style.script {
        GlyphId(*DATA.script.get(&id.0).unwrap_or(&id.0))
    } else {
        id
    })
}
/// 空白字形没有轮廓，宽度由 hmtx 单独给出。
pub(super) fn bounds(id: GlyphId) -> [f64; 4] {
    FONT.glyph_bounding_box(id).map_or([0.; 4], |b| {
        [
            b.x_min.into(),
            b.x_max.into(),
            b.y_min.into(),
            b.y_max.into(),
        ]
    })
}
/// 在字体的尺寸序列中找包住指定范围的最小字形，需要额外拼接时交由通用后端。
pub(super) fn variant(
    id: GlyphId,
    vertical: bool,
    size: f64,
    span: Option<(f64, f64)>,
) -> Option<GlyphId> {
    let variants = MATH.variants?;
    let table = if vertical {
        variants.vertical_constructions
    } else {
        variants.horizontal_constructions
    };
    let Some(construction) = table.get(id) else {
        return Some(id);
    };
    let mut largest = id;
    for entry in construction.variants {
        largest = entry.variant_glyph;
        if let Some((low, high)) = span {
            let [_, _, l, h] = bounds(largest);
            if l <= low && h >= high {
                return Some(largest);
            }
        } else if f64::from(entry.advance_measurement) >= size {
            return Some(largest);
        }
    }
    if construction.assembly.is_some()
        && span.is_none_or(|(a, b)| b - a > bounds(largest)[3] - bounds(largest)[2])
    {
        None
    } else {
        Some(largest)
    }
}
/// 推断运算符前缀、中缀、后缀和孤立情形。位置优先级沿用基准词典。
fn params(node: El<'_>, text: &str) -> Option<&'static Params> {
    let forms = DATA.operators.get(text)?;
    // 显式上下限的大算子是独立分组，独立运算符不继承行间空白。
    if matches!(tag(node.parent_element()?), "mover" | "munder")
        && node.attribute("movablelimits").is_none()
        && node.next_sibling_element().is_some()
    {
        return None;
    }
    let p = tag(node.parent_element()?);
    if matches!(p, "mover" | "munder")
        && node.prev_sibling_element().is_some()
        && !node.has_attribute("stretchy")
    {
        return None;
    }
    let form = node.attribute("form").unwrap_or_else(|| {
        if matches!(p, "msub" | "msup" | "msubsup") {
            return "prefix";
        }
        match (
            node.prev_sibling_element().is_some(),
            node.next_sibling_element().is_some(),
        ) {
            (false, false) => "none",
            (false, true) => "prefix",
            _ if !is_row(p) => "prefix",
            (true, false) => "postfix",
            _ => "infix",
        }
    });
    if form == "none" {
        return None;
    }
    [form, "infix", "postfix", "prefix"]
        .into_iter()
        .find_map(|key| forms.get(key).filter(|m| !m.is_empty()))
}
/// 对一个标识符、数字串或运算符进行排版，保留首字形边界和末字形的推进量。
pub(super) fn run(node: El<'_>, style: Style<'_>) -> Option<Area> {
    let text = node.text().unwrap_or("");
    let text = if tag(node) == "mtext" {
        text
    } else {
        text.trim()
    };
    if text.is_empty() {
        return Some(Area::default());
    }
    let op = (tag(node) == "mo" && !text.chars().all(char::is_numeric))
        || (tag(node) == "mi" && DATA.operators.contains_key(text));
    let dict = op.then(|| params(node, text)).flatten();
    let attr = |key: &str| {
        if matches!(key, "lspace" | "rspace") {
            if style.width.is_some() {
                return "";
            }
            return dict
                .and_then(|d| d.get(key))
                .map(String::as_str)
                .unwrap_or("");
        }
        node.attribute(key)
            .or_else(|| dict?.get(key).map(String::as_str))
            .unwrap_or("")
    };
    let parent = node.parent_element()?;
    let script_parent = matches!(tag(parent), "msub" | "msup" | "msubsup");
    let single = text.chars().nth(1).is_none();
    let italic = !op && tag(node) == "mi" && single;
    let large = op && attr("largeop") == "true" && style.display;
    let movable = op && attr("movablelimits") == "true";
    // 只有独立展示公式经过紧凑样式预处理。行内分数仍按同一行的墨迹范围拉伸算子。
    // 横向重音只按底数字宽选择字形，不参与定界符的垂直拉伸预排。
    let stretch = op
        && style.width.is_none()
        && attr("stretchy") == "true"
        && !(style.block && text == "∑" && !style.display)
        && !(movable && matches!(tag(parent), "msub" | "msup" | "munder" | "mover"));
    let min = style
        .length(attr("minsize"))
        .max(style.length(attr("maxsize")));
    let right = if op { style.length(attr("rspace")) } else { 0. };
    let mut x = if op && !style.script {
        style.length(attr("lspace"))
    } else {
        0.
    };
    if stretch
        && style.stretch.is_some()
        && DATA.leftfences.contains(text)
        && parent.prev_sibling_element().is_some()
        && parent.parent_element().is_some_and(|n| is_row(tag(n)))
    {
        x += style.space(2.);
    }
    let mut area = Area::new(0., 0., f64::INFINITY, f64::NEG_INFINITY);
    area.after = right;
    area.movable = movable;
    area.integral = DATA.integrals.contains(text);
    let scale = style.scale();
    // 省略整数部分的小数在基线中是连续标识符，编号 A.1 中的 .1 也遵守相同的间距。
    let pad = !op && !single && (tag(node) == "mi" || tag(node) == "mn" && text.starts_with('.'));
    for c in pad
        .then_some('\u{2009}')
        .into_iter()
        .chain(text.chars())
        .chain((pad && !script_parent).then_some('\u{2009}'))
    {
        let mut id = glyph(c, style, italic)?;
        if area.marks.is_empty() {
            area.left = bounds(id)[0] * scale
        }
        if large {
            id = variant(id, true, C.display_operator_min_height().into(), None)?
        }
        if let Some(w) = style.width.filter(|_| op) {
            let Some(g) = variant(id, false, w / scale, None) else {
                if !single {
                    return None;
                }
                return assembled(id, w / scale, scale, false);
            };
            id = g;
        } else if min > 0. {
            id = variant(id, true, min / scale, None)?
        } else if stretch && let Some((l, h)) = style.stretch {
            let (bottom, top) = (l / scale, h / scale);
            if let Some(g) = variant(id, true, 0., Some((bottom, top))) {
                id = g
            } else if single {
                let axis = value(C.axis_height());
                let height = (-2. * (bottom + axis)).max(2. * (top - axis));
                let mut glyph = assembled(id, height, scale, true)?;
                for mark in &mut glyph.marks {
                    mark.x += x;
                }
                glyph.right = x + glyph
                    .right
                    .max(glyph.advance + if style.script { 0. } else { right });
                glyph.advance = glyph.right;
                return Some(glyph);
            } else {
                return None;
            }
        }
        let [l, r, low, high] = bounds(id).map(|v| v * scale);
        if !op && tag(node) != "mtext" {
            x -= l.min(0.)
        }
        area.low = area.low.min(low);
        area.high = area.high.max(high);
        area.marks.push(Mark {
            x,
            y: 0.,
            ink: Ink::Glyph(id, scale),
        });
        let advance = f64::from(FONT.glyph_hor_advance(id)?) * scale;
        area.right = if op {
            area.right.max(x + r)
        } else {
            x + r.max(advance)
        };
        x += advance;
    }
    if op && !style.script {
        area.right = area.right.max(x + right)
    }
    if tag(node) == "mtext" {
        area.right = x
    }
    if style.natural && stretch {
        area.low = 999.;
        area.high = -999.;
    }
    area.advance = area.right;
    Some(area)
}

/// 按 OpenType 组装表拼接长箭头、重音和竖直定界符。直接求扩展件数量，限制极端长度。
fn assembled(id: GlyphId, width: f64, scale: f64, vertical: bool) -> Option<Area> {
    let variants = MATH.variants?;
    let table = if vertical {
        variants.vertical_constructions
    } else {
        variants.horizontal_constructions
    };
    let assembly = table.get(id)?.assembly?;
    let overlap = f64::from(variants.min_connector_overlap);
    let mut fixed = overlap;
    let mut step = 0.;
    for p in assembly.parts {
        let w = f64::from(p.full_advance) - overlap;
        if p.part_flags.extender() {
            step += w
        } else {
            fixed += w
        }
    }
    if step <= 0. || width <= 0. {
        return None;
    }
    let n = ((width - fixed) / step).ceil().max(0.) as usize;
    if n > 256 {
        return None;
    }
    let parts: Vec<_> = assembly
        .parts
        .into_iter()
        .flat_map(|p| std::iter::repeat_n(p, if p.part_flags.extender() { n } else { 1 }))
        .collect();
    let extra = (fixed + step * n as f64 - width) / parts.len().saturating_sub(1).max(1) as f64;
    if vertical {
        let mut out = Area::new(f64::INFINITY, 0., 0., 0.);
        let mut y = value(C.axis_height()) - width / 2.;
        out.low = y.trunc() * scale;
        for part in parts {
            let [left, right, low, high] = bounds(part.glyph_id);
            out.left = out.left.min(left * scale);
            out.right = out.right.max(right * scale);
            out.high = (y + high - low).trunc() * scale;
            out.advance = out
                .advance
                .max(f64::from(FONT.glyph_hor_advance(part.glyph_id)?) * scale);
            out.marks.push(Mark {
                x: 0.,
                y: -(y - low) * scale,
                ink: Ink::Glyph(part.glyph_id, scale),
            });
            y += f64::from(part.full_advance) - overlap - extra;
        }
        return (!out.marks.is_empty()).then_some(out);
    }
    let mut row = Area::new(bounds(id)[0] * scale, 0., f64::INFINITY, f64::NEG_INFINITY);
    let mut x = 0.;
    for part in parts {
        let [_, right, low, high] = bounds(part.glyph_id);
        row.marks.push(Mark {
            x: x * scale,
            y: 0.,
            ink: Ink::Glyph(part.glyph_id, scale),
        });
        row.low = row.low.min(low * scale);
        row.high = row.high.max(high * scale);
        row.right = (x + right).trunc() * scale;
        x += f64::from(part.full_advance) - overlap - extra;
    }
    row.advance = row.right;
    Some(row)
}
