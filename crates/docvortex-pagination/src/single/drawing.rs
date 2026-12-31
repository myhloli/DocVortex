//! 严格核验单图页实际执行的绘图指令；除完整裁剪和无副作用的图形状态外，其他操作保留原文档。
use super::*;
use lopdf::content::Content;
pub(super) struct Drawing<'a> {
    pub image: &'a Stream,
    pub matrix: [f64; 6],
    pub rotation: i32,
    pub intent: &'static str,
}
/// 数组只接受精确项数的有限数值。
fn numbers<const N: usize>(values: &[Object]) -> Checked<[f64; N]> {
    let mut found = [0.; N];
    if values.len() != N {
        return Err(Skip("invalid_geometry"));
    }
    for (slot, item) in found.iter_mut().zip(values) {
        *slot = item
            .as_float_f64()
            .ok()
            .filter(|x| x.is_finite())
            .ok_or(Skip("invalid_geometry"))?;
    }
    Ok(found)
}
/// PDF 实数有截位，页面包含关系使用基线的相对和绝对容差。
fn same<const N: usize>(a: [f64; N], b: [f64; N]) -> bool {
    a.into_iter()
        .zip(b)
        .all(|(x, y)| (x - y).abs() <= 1e-6f64.max(1e-8 * x.abs().max(y.abs())))
}
/// 确认页面无图层、交互组件和非等价的裁剪区。
fn geometry(doc: &Document, page: &Dictionary) -> Checked<([f64; 4], i32)> {
    if ["Annots", "Group", "AA", "VP"]
        .iter()
        .any(|k| page.has(k.as_bytes()))
    {
        return Err(Skip("page_overlays_or_annotations"));
    }
    let rotation =
        inherited(doc, page, b"Rotate").map_or(0., |x| x.as_float_f64().unwrap_or(f64::NAN));
    if !matches!(rotation, 0.0 | 90.0 | 180.0 | 270.0)
        || entry(doc, page, b"UserUnit").is_some_and(|x| x.as_float_f64().ok() != Some(1.))
    {
        return Err(Skip("rotated_or_scaled_page"));
    }
    let media = numbers::<4>(
        inherited(doc, page, b"MediaBox")
            .ok_or_else(|| invalid(MALFORMED))?
            .as_array()?,
    )?;
    if media[2] <= media[0] || media[3] <= media[1] {
        return Err(Skip("unsupported_media_box"));
    }
    if let Some(crop) = inherited(doc, page, b"CropBox")
        && !same(numbers(crop.as_array()?)?, media)
    {
        return Err(Skip("cropped_page"));
    }
    Ok((media, rotation as i32))
}
/// 有效颜色意图均以包含前导斜线的稳定名称保存。
fn intent_name(x: &Object) -> Option<&'static str> {
    match x.as_name().ok()? {
        b"RelativeColorimetric" => Some("/RelativeColorimetric"),
        b"Perceptual" => Some("/Perceptual"),
        b"AbsoluteColorimetric" => Some("/AbsoluteColorimetric"),
        b"Saturation" => Some("/Saturation"),
        _ => None,
    }
}
/// 只有不改变可见像素的图形状态才能在图像提取后省略。
fn state(
    doc: &Document,
    resources: &Dictionary,
    args: &[Object],
    mut intent: &'static str,
) -> Checked<&'static str> {
    let bad = Skip("unsupported_extgstate");
    let [id] = args else { return Err(bad) };
    let states = entry(doc, resources, b"ExtGState").and_then(|s| s.as_dict().ok());
    let Some(d) = states
        .and_then(|s| entry(doc, s, id.as_name().ok()?))
        .and_then(|x| x.as_dict().ok())
    else {
        return Err(bad);
    };
    for (k, v) in d.iter() {
        let x = doc.dereference(v)?.1;
        let valid = match k.as_slice() {
            b"Type" => name(Some(x)) == Some(b"ExtGState".as_slice()),
            b"SMask" => name(Some(x)) == Some(b"None".as_slice()),
            b"OPM" => x.as_float_f64().ok() == Some(0.),
            b"ca" | b"CA" => x.as_float_f64().ok() == Some(1.),
            b"BM" => {
                name(Some(x)) == Some(b"Normal".as_slice())
                    || matches!(x,Object::Array(arr) if arr.len()==1&&name(arr.first())==Some(b"Normal".as_slice()))
            }
            b"AIS" | b"SA" => x.as_bool().is_ok(),
            b"OP" | b"op" => x.as_bool().ok() == Some(false),
            b"RI" => {
                if let Some(value) = intent_name(x) {
                    intent = value;
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if !valid {
            return Err(bad);
        }
    }
    Ok(intent)
}
/// 直接使用 PDF 语法解析器，不以正则猜测图形操作或读取无限解压流。
fn commands(doc: &Document, page: &Dictionary) -> Checked<Content<Vec<lopdf::content::Operation>>> {
    let body = entry(doc, page, b"Contents").ok_or(Skip("missing_image_drawing"))?;
    let streams = match body {
        Object::Array(a) => a.as_slice(),
        _ => std::slice::from_ref(body),
    };
    if streams.len() > 16 {
        return Err(limit("Too many PDF content streams").into());
    }
    let mut data = vec![];
    for stream in streams {
        let s = doc.dereference(stream)?.1.as_stream()?;
        data.extend_from_slice(&bounded(doc, s, 65536 - data.len())?);
        data.push(b'\n');
        if data.len() > 65536 {
            return Err(limit("PDF content exceeds adaptation budget").into());
        }
    }
    let parsed = Content::decode(&data)?;
    if parsed.operations.len() > 4096 {
        return Err(limit("Too many PDF drawing operations").into());
    }
    Ok(parsed)
}
/// 追踪图形堆栈和正比例平移，最终矩阵必须覆盖页面或在明确允许的留白范围内。
pub(super) fn inspect<'a>(
    doc: &'a Document,
    page: &'a Dictionary,
    letterboxed: bool,
) -> Checked<Drawing<'a>> {
    let ([x0, y0, x1, y1], rotation) = geometry(doc, page)?;
    let (w, h) = (x1 - x0, y1 - y0);
    let resources = inherited(doc, page, b"Resources")
        .ok_or(Skip("missing_image_resources"))?
        .as_dict()?;
    if resources
        .iter()
        .any(|(k, _)| !matches!(k.as_slice(), b"XObject" | b"ProcSet" | b"ExtGState"))
    {
        return Err(Skip("additional_resources"));
    }
    let xs = entry(doc, resources, b"XObject")
        .ok_or(Skip("missing_image_resources"))?
        .as_dict()?;
    if xs.len() != 1 {
        return Err(Skip("image_object_count"));
    }
    let (id, image) = xs.iter().next().unwrap();
    let image = doc
        .dereference(image)?
        .1
        .as_stream()
        .map_err(|_| Skip("form_or_nonimage_object"))?;
    if name(entry(doc, &image.dict, b"Subtype")) != Some(b"Image".as_slice()) {
        return Err(Skip("form_or_nonimage_object"));
    }
    let mut matrix = [1., 0., 0., 1., 0., 0.];
    let mut intent = "/RelativeColorimetric";
    let mut stack = vec![];
    let mut drawing = None;
    let mut clip = 0;
    for op in commands(doc, page)?.operations {
        let args = op.operands.as_slice();
        let operator = op.operator.as_str();
        if clip != 0 {
            match (clip, operator, args) {
                (1, "W" | "W*", []) => clip = 2,
                (2, "n", []) => clip = 0,
                _ => return Err(Skip("unsupported_clip_path")),
            }
            continue;
        }
        let [ma, _, _, md, me, mf] = matrix;
        match (operator, args) {
            ("q", []) => {
                if stack.len() >= 32 {
                    return Err(limit("PDF graphics stack exceeds adaptation budget").into());
                }
                stack.push((matrix, intent));
            }
            ("Q", []) => {
                (matrix, intent) = stack.pop().ok_or(Skip("unbalanced_graphics_stack"))?;
            }
            ("cm", _) => {
                let [a, b, c, d, e, f] = numbers(args)?;
                if b != 0. || c != 0. || a <= 0. || d <= 0. {
                    return Err(Skip("rotated_or_reflected_image"));
                }
                matrix = [ma * a, 0., 0., md * d, ma * e + me, md * f + mf];
            }
            ("gs", _) => intent = state(doc, resources, args, intent)?,
            ("ri", [x]) if intent_name(x).is_some() => intent = intent_name(x).unwrap(),
            ("re", _) => {
                let [x, y, width, height] = numbers(args)?;
                if !same(
                    [ma * x + me, md * y + mf, ma * width, md * height],
                    [x0, y0, w, h],
                ) {
                    return Err(Skip("partial_clip_or_path"));
                }
                clip = 1;
            }
            ("Do", [x]) if name(Some(x)) == Some(id.as_slice()) => {
                let covered = if letterboxed {
                    x0 - 0.001 <= me
                        && me + ma <= x1 + 0.001
                        && y0 - 0.001 <= mf
                        && mf + md <= y1 + 0.001
                } else {
                    same(matrix, [w, 0., 0., h, x0, y0])
                };
                if drawing.is_some() || !covered {
                    return Err(Skip("repeated_or_partial_image"));
                }
                drawing = Some((matrix, intent));
            }
            _ => return Err(Skip("additional_drawing_or_unsupported_operator")),
        }
    }
    if !stack.is_empty() || clip != 0 {
        return Err(Skip("incomplete_image_drawing"));
    }
    let (matrix, intent) = drawing.ok_or(Skip("incomplete_image_drawing"))?;
    let intent =
        entry(doc, &image.dict, b"Intent").map_or(intent, |o| intent_name(o).unwrap_or(""));
    Ok(Drawing {
        image,
        matrix,
        rotation,
        intent,
    })
}
