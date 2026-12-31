//! 矢量页的受限绘制。所有属性先通过类型和范围检查，仅将重新生成的数值与枚举交给 resvg。
use super::{
    geometry::*,
    package::{Archive, El, Element},
    path::{Budget, Command},
    resources::{Style, no, yes},
    *,
};
use docvortex_common::{
    assets::{MAX_DECODED_RASTER_DIMENSION, MAX_DECODED_RASTER_PIXELS},
    unicode::repr,
};
use std::{collections::HashMap, fmt::Write, rc::Rc};

pub(crate) struct Clip {
    commands: Vec<Command>,
    m: Matrix,
    rule: &'static str,
}
pub(crate) type Clips = Vec<Rc<[Clip]>>;
pub(crate) struct Vector {
    pub commands: Vec<Command>,
    pub transform: Matrix,
    pub boundary: BBox,
    pub style: Style,
    clips: Clips,
}
/// 有绘图指令时不允许无效矩阵退化为单位矩阵。
fn affine(n: El<'_>) -> Result<Matrix> {
    n.attribute("CTM").map_or(Ok(ID), |s| {
        numbers(s).ok_or_else(|| parse_error("invalid affine matrix"))
    })
}
/// 数字字段缺失使用规定缺省值，拒绝非有限数和词法错误。
fn number(s: Option<&str>, default: f64) -> Result<f64> {
    let Some(s) = s else { return Ok(default) };
    let n = s
        .trim()
        .parse::<f64>()
        .map_err(|_| parse_error(format!("could not convert string to float: {}", repr(s))))?;
    if !n.is_finite() {
        return Err(parse_error("non-finite drawing parameter"));
    }
    Ok(n)
}
/// 映射非零绕组和奇偶两种合法规则。
fn rule(s: Option<&str>) -> Result<&'static str> {
    match s {
        None | Some("NonZero") => Ok("nonzero"),
        Some("Even-Odd") => Ok("evenodd"),
        Some(v) => Err(parse_error(format!("unsupported fill rule: {v}"))),
    }
}
/// 同组内区域取并集，不同组按嵌套关系取交集；共用祖先裁剪不复制命令。
pub(crate) fn clips(node: El<'_>, m: Matrix, budget: &mut Budget) -> Result<Clips> {
    let mut groups = vec![];
    let Some(clips) = node.child("Clips") else {
        return Ok(groups);
    };
    for clip in clips.elements() {
        let mut regions = vec![];
        for area in clip.elements().filter(|v| v.name() == "Area") {
            let mut children = area.elements();
            let path = children
                .next()
                .filter(|p| p.name() == "Path" && children.next().is_none())
                .ok_or_else(|| parse_error("only path clip regions are supported"))?;
            if !no(path.attr("Stroke")) && !yes(path.attr("Fill")) {
                return Err(parse_error("stroke-only clip region is unsupported"));
            }
            let commands = budget.parse(&path.value("AbbreviatedData"))?;
            if !matches!(commands.first(), Some(Command::Move(_))) {
                return Err(parse_error("invalid clip commands"));
            }
            let mut t = affine(area)?;
            if let Some(boundary) = rect(path.attr("Boundary")) {
                t = compose(t, translation(boundary))
            }
            let t = compose(t, affine(path)?);
            regions.push(Clip {
                commands,
                m: compose(m, t),
                rule: rule(path.attribute("Rule"))?,
            });
        }
        if regions.is_empty() {
            return Err(parse_error("empty clip region"));
        }
        groups.push(Rc::from(regions));
    }
    Ok(groups)
}
/// 构造可重放的路径，父边界和本地裁剪分别保留在页面坐标中。
pub(crate) fn build(
    n: El<'_>,
    parent: Matrix,
    clip: BBox,
    style: Style,
    budget: &mut Budget,
    prior: &Clips,
) -> Result<Option<Vector>> {
    if style.get("Visible").is_some_and(|v| no(v))
        || number(style.get("Alpha").map(String::as_str), 255.)? == 0.
    {
        return Ok(None);
    }
    let b = rect(n.attr("Boundary")).ok_or_else(|| parse_error("invalid path boundary"))?;
    let Some(boundary) = transform(b, parent).and_then(|v| intersect(v, clip)) else {
        return Ok(None);
    };
    let transform = compose(compose(parent, translation(b)), affine(n)?);
    let commands = budget.parse(&n.value("AbbreviatedData"))?;
    if !matches!(commands.first(), Some(Command::Move(_))) {
        return Err(parse_error("invalid or unsupported path commands"));
    }
    let mut groups = prior.clone();
    groups.extend(clips(n, transform, budget)?);
    Ok(Some(Vector {
        commands,
        transform,
        boundary,
        style,
        clips: groups,
    }))
}
/// 仅处理灰度、RGB 和 CMYK 的直接分量，资源色或渐变显式报错。
fn color(style: &Style, prefix: &str) -> Result<([u8; 3], f64)> {
    let get = |k: &str| style.get(&format!("{prefix}.{k}")).map(String::as_str);
    if get("Unsupported").is_some() || get("ColorSpace").is_some() {
        return Err(parse_error("unsupported color resource or paint"));
    }
    let values = get("Value")
        .unwrap_or("0 0 0")
        .split_whitespace()
        .map(|s| number(Some(s), 0.))
        .collect::<Result<Vec<_>>>()?;
    if values.iter().any(|n| !(0.0..=255.).contains(n)) {
        return Err(parse_error("color component outside byte range"));
    }
    let rgb = match *values.as_slice() {
        [x] => [x; 3],
        [r, g, b] => [r, g, b],
        [c, m, y, k] => [c, m, y].map(|n| 255. * (1. - n / 255.) * (1. - k / 255.)),
        _ => return Err(parse_error("unsupported color components")),
    };
    let alpha = number(get("Alpha"), 255.)?;
    if !(0.0..=255.).contains(&alpha) {
        return Err(parse_error("color alpha outside byte range"));
    }
    Ok((rgb.map(|v| v.round_ties_even() as u8), alpha / 255.))
}
/// 将类型化的笔画、填色和虚线转换为绘制属性，不直接拼入文档原始属性。
fn paint(style: &Style, buf: &mut String) -> Result<()> {
    let get = |k: &str| style.get(k).map(String::as_str);
    let alpha = number(get("Alpha"), 255.)?;
    if !(0.0..=255.).contains(&alpha) {
        return Err(parse_error("alpha outside byte range"));
    }
    write!(
        buf,
        " opacity=\"{}\" fill-rule=\"{}\"",
        alpha / 255.,
        rule(get("Rule"))?
    )
    .unwrap();
    for (prefix, key, name, default) in [
        ("FillColor", "Fill", "fill", "false"),
        ("StrokeColor", "Stroke", "stroke", "true"),
    ] {
        if yes(get(key).unwrap_or(default)) {
            let ([r, g, b], a) = color(style, prefix)?;
            write!(buf, " {name}=\"rgb({r},{g},{b})\" {name}-opacity=\"{a}\"").unwrap();
        } else {
            write!(buf, " {name}=\"none\"").unwrap();
        }
    }
    let width = number(get("LineWidth"), 0.353)?;
    if width < 0. {
        return Err(parse_error("negative stroke width"));
    }
    let cap = get("Cap").unwrap_or("Butt");
    let join = get("Join").unwrap_or("Miter");
    if !matches!(cap, "Butt" | "Round" | "Square") || !matches!(join, "Miter" | "Round" | "Bevel") {
        return Err(parse_error("unsupported stroke style"));
    }
    let miter = number(get("MiterLimit"), 3.528)?;
    if miter < 1. {
        return Err(parse_error("invalid miter limit"));
    }
    write!(buf," stroke-width=\"{width}\" stroke-linecap=\"{}\" stroke-linejoin=\"{}\" stroke-miterlimit=\"{miter}\"",cap.to_ascii_lowercase(),join.to_ascii_lowercase()).unwrap();
    if let Some(s) = get("DashPattern") {
        if s.chars().count() > 4096 {
            return Err(DocumentError::format(
                FormatException::OfdResourceLimitError,
                "OFD dash pattern exceeds drawing parameter budget",
            ));
        }
        let dash = s
            .split_whitespace()
            .map(|s| number(Some(s), 0.))
            .collect::<Result<Vec<_>>>()?;
        if dash.iter().any(|v| *v < 0.) || dash.iter().all(|v| *v == 0.) {
            return Err(parse_error("invalid dash pattern"));
        }
        write!(
            buf,
            " stroke-dasharray=\"{}\" stroke-dashoffset=\"{}\"",
            dash.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(" "),
            number(get("DashOffset"), 0.)?
        )
        .unwrap();
    }
    Ok(())
}
/// 使用十二位有效数字输出源坐标，避免精度变化被下游的单精度树放大。
fn coords(values: &[f64], buf: &mut String) {
    for (i, n) in values.iter().enumerate() {
        if i > 0 {
            buf.push(' ')
        }
        if n.fract() == 0. && n.abs() < 1e12 {
            write!(buf, "{n}").unwrap()
        } else {
            write!(buf, "{n:.11e}").unwrap()
        }
    }
}
/// 路径命令与变换矩阵共同决定对象的最终位置。
fn path(commands: &[Command], m: Matrix, buf: &mut String) {
    buf.push_str("<path d=\"");
    for cmd in commands {
        let (name, params): (char, &[f64]) = match cmd {
            Command::Move(p) => ('M', p),
            Command::Line(p) => ('L', p),
            Command::Close => ('Z', &[]),
            Command::Curve(name, v) => (*name, v),
        };
        buf.push(name);
        coords(params, buf);
        buf.push(' ');
    }
    buf.push_str("\" transform=\"matrix(");
    coords(&m, buf);
    buf.push_str(")\"");
}
/// 编写与参考页面同尺寸的独立 SVG，复用同一裁剪定义并逐批核对总预算。
fn markup(paths: &[Vector], box_mm: BBox, w: u32, h: u32) -> Result<String> {
    let [x, y, r, b] = box_mm;
    let mut defs = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="{x} {y} {} {}"><defs>"#,
        r - x,
        b - y
    );
    let mut body = String::new();
    let mut known = HashMap::new();
    for (i, p) in paths.iter().enumerate() {
        let [x, y, r, b] = p.boundary;
        write!(defs,"<clipPath id=\"boundary{i}\" clipPathUnits=\"userSpaceOnUse\"><rect x=\"{x}\" y=\"{y}\" width=\"{}\" height=\"{}\"/></clipPath>",r-x,b-y).unwrap();
        write!(body, "<g clip-path=\"url(#boundary{i})\">").unwrap();
        for group in &p.clips {
            let index = known.len();
            let id = known.entry(group.as_ptr()).or_insert_with(|| {
                write!(
                    defs,
                    "<clipPath id=\"clip{index}\" clipPathUnits=\"userSpaceOnUse\">"
                )
                .unwrap();
                for region in group.iter() {
                    path(&region.commands, region.m, &mut defs);
                    write!(defs, " clip-rule=\"{}\"/>", region.rule).unwrap();
                }
                defs.push_str("</clipPath>");
                index
            });
            write!(body, "<g clip-path=\"url(#clip{id})\">").unwrap();
        }
        path(&p.commands, p.transform, &mut body);
        paint(&p.style, &mut body)?;
        body.push_str("/>");
        for _ in 0..=p.clips.len() {
            body.push_str("</g>")
        }
        if body.len() + defs.len() + 13 > 128 << 20 {
            return Err(DocumentError::format(
                FormatException::OfdResourceLimitError,
                "OFD generated SVG exceeds XML entry budget",
            ));
        }
    }
    defs.push_str("</defs>");
    defs.push_str(&body);
    defs.push_str("</svg>");
    Ok(defs)
}
/// 先计算像素预算，超出时保持宽高比缩放。
pub(crate) fn size(b: BBox) -> ([u32; 2], bool) {
    let w = b[2] - b[0];
    let h = b[3] - b[1];
    let max = limit(
        "ofd.vector.MAX_DECODED_RASTER_PIXELS",
        MAX_DECODED_RASTER_PIXELS as usize,
    );
    let dim = MAX_DECODED_RASTER_DIMENSION as f64;
    let target = 200. / 25.4;
    let scale = f64::min(target, dim / w)
        .min(dim / h)
        .min((max as f64 / w / h).sqrt());
    ([w, h].map(|n| ((n * scale) as u32).max(1)), scale < target)
}
/// 白底栅格化，空白页仍计入生成资源预算，避免大量重复空白图绕过上限。
pub(crate) fn render(
    paths: &[Vector],
    b: BBox,
    [w, h]: [u32; 2],
    archive: &Archive<'_>,
) -> Result<Option<Vec<u8>>> {
    let xml = markup(paths, b, w, h)?;
    let mut opts = resvg::usvg::Options::default();
    opts.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let tree = resvg::usvg::Tree::from_str(&xml, &opts).map_err(|e| parse_error(e.to_string()))?;
    let mut pixels =
        tiny_skia::Pixmap::new(w, h).ok_or_else(|| parse_error("invalid image size"))?;
    pixels.fill(tiny_skia::Color::WHITE);
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixels.as_mut(),
    );
    let png = pixels
        .encode_png()
        .map_err(|e| parse_error(e.to_string()))?;
    archive.charge(png.len())?;
    Ok((!pixels.data().iter().all(|&v| v == 255)).then_some(png))
}
