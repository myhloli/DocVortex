//! 矢量页只在文字归属和所有可见绘制均可核验时切片。
use super::*;
use budget::Operations;
use docvortex_core::extraction::multiply;
use lopdf::{content::Operation, dictionary};
use std::collections::HashMap;
mod forms;
mod segments;
type Matrix = [f64; 6];
const ID: Matrix = [1., 0., 0., 1., 0., 0.];
/// 严格读取操作数和矩阵，异常长度保留调用层的降级诊断。
fn numbers<const N: usize>(v: &[Object]) -> Checked<[f64; N]> {
    if v.len() != N {
        let message = if v.len() < N {
            format!(
                "not enough values to unpack (expected {N}, got {})",
                v.len()
            )
        } else {
            format!("too many values to unpack (expected {N})")
        };
        return Err(Unsupported(format!("vector_processing_error: {message}")));
    }
    let mut out = [0.; N];
    for (value, obj) in out.iter_mut().zip(v) {
        *value = obj.as_float_f64()?
    }
    Ok(out)
}
/// 将任意对角点顺序规范为左下与右上角。
fn normalized([x, y, r, b]: Box4) -> Box4 {
    [x.min(r), y.min(b), x.max(r), y.max(b)]
}
/// PDF 原生矩形可以由两个相反方向的对角点定义。
pub(super) fn rect(r: &Document, d: &Dictionary, k: &[u8]) -> Checked<Box4> {
    let v = field(r, d, k)?.ok_or(Structure)?.as_array()?;
    Ok(normalized(numbers(v)?))
}
/// 原页可见区取媒体框与裁剪框交集，再转换到转正后的底左原点。
fn geometry(c: &Candidate<'_>) -> Checked<(Matrix, Size)> {
    let (r, d) = (c.reader, c.source);
    let media = rect(r, d, b"MediaBox")?;
    let crop = if d.has(b"CropBox") {
        rect(r, d, b"CropBox")?
    } else {
        media
    };
    let [x, y, x1, y1] = [
        media[0].max(crop[0]),
        media[1].max(crop[1]),
        media[2].min(crop[2]),
        media[3].min(crop[3]),
    ];
    let (w, h) = (x1 - x, y1 - y);
    if !w.is_finite() || !h.is_finite() || w <= 0. || h <= 0. {
        return unsupported("page_geometry");
    }
    Ok(match number(r, d, b"Rotate", 0.)?.rem_euclid(360.) {
        0. => ([1., 0., 0., 1., -x, -y], [w, h]),
        90. => ([0., -1., 1., 0., -y, x1], [h, w]),
        180. => ([-1., 0., 0., -1., x1, y1], [w, h]),
        270. => ([0., 1., -1., 0., y1, -x], [h, w]),
        _ => return unsupported("page_geometry"),
    })
}
/// 将图形四角映射到指定轴，矩阵中包含裁剪框和平移。
fn bounds(m: Matrix, [x, y, r, b]: Box4, axis: usize) -> Size {
    let v =
        [[x, y], [r, y], [r, b], [x, b]].map(|p| p[0] * m[axis] + p[1] * m[axis + 2] + m[axis + 4]);
    [
        v.into_iter().fold(f64::INFINITY, f64::min),
        v.into_iter().fold(f64::NEG_INFINITY, f64::max),
    ]
}
/// 用 PDF 定点语法保留原矩阵系数的精度。
fn cm([a, b, c, d, e, f]: Matrix) -> String {
    format!("{a:.10} {b:.10} {c:.10} {d:.10} {e:.10} {f:.10} cm\n")
}
/// 根据原始 Form 边界识别整页拼接，首尾允许各自独立的一块内联绘制。
pub fn seams(c: &Candidate<'_>, ops: &Operations) -> Checked<Option<Vec<f64>>> {
    #[cfg(feature = "validation")]
    if c.l.retry {
        return Ok(Some(vec![0., 950., 1900.]));
    }
    let r = c.reader;
    let objects = dict(r, dict(r, c.source, b"Resources")?, b"XObject")?;
    let mut has_forms = false;
    for (_, v) in objects {
        if let Some(d) = as_dict(resolve(r, v)?)
            && named(r, d, b"Subtype", b"Form")?
        {
            has_forms = true;
            break;
        }
    }
    if !has_forms {
        return Ok(None);
    }
    let (norm, [width, height]) = geometry(c)?;
    let result = segments::assign(c, ops, norm, &[0., height], true)?;
    let mut leaves = result.leaves;
    let cap = c.o.pagination.max_pages;
    if leaves.is_empty() || leaves.len() > cap {
        return Ok(None);
    }
    leaves.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let valid = |h: f64| (0.4..=2.5).contains(&(h / width));
    if leaves
        .iter()
        .any(|[a, b, x, r]| width.min(*r) - x.max(0.) < width * 0.95 || !valid(b - a))
    {
        return Ok(None);
    }
    let mut cuts = vec![0.];
    for p in leaves.windows(2) {
        if (p[0][1] - p[1][0]).abs() > 1. {
            return Ok(None);
        }
        cuts.push((p[0][1] + p[1][0]) * 0.5);
    }
    let first = leaves[0][0];
    let last = leaves.last().unwrap()[1];
    let [low, high] = result.inline;
    if low <= high {
        if leaves.len() + 1 > cap {
            return Ok(None);
        }
        let (top, bottom) = ((height - high).max(0.), (height - low).min(height));
        if (last - height).abs() <= 1. && valid(first) && top >= -1. && bottom <= first + 1. {
            cuts.insert(1, first)
        } else if first.abs() <= 1.
            && valid(height - last)
            && top >= last - 1.
            && bottom <= height + 1.
        {
            cuts.push(last)
        } else {
            return Ok(None);
        }
    } else if leaves.len() < 2 || first.abs() > 1. || (last - height).abs() > 1. {
        return Ok(None);
    }
    cuts.push(height);
    Ok(Some(cuts))
}
/// 创建共享资源的真实切片，使用裁剪框或平移矩阵维持原先的图案坐标。
pub fn build(c: &Candidate<'_>, cuts: &[f64], ops: &Operations) -> Checked<Vec<u8>> {
    let r = c.reader;
    let (norm, [width, height]) = geometry(c)?;
    let mut cuts = cuts.to_vec();
    let last = cuts.last_mut().ok_or(Structure)?;
    if (*last - height).abs() > 0.01 {
        return unsupported("page_box_mismatch");
    }
    *last = height;
    let segments = segments::assign(c, ops, norm, &cuts, false)?;
    if !segments.extra.is_empty()
        && field(r, r.catalog()?, b"OCProperties")?.is_some()
        && c.doc.page_count() > 1
    {
        return unsupported("oc_wrapped_form");
    }
    let mut writer = writer::Combined::new(r)?;
    writer.layers()?;
    let resources = writer.resources(c.source)?;
    for (name, (obj, scope)) in &segments.extra {
        let mut v = (*obj).clone();
        if let Some(scope) = scope {
            v.as_stream_mut()?.dict.set("Resources", (*scope).clone())
        }
        let mapped = writer.clone_object(&v)?;
        let id = writer.pdf.add_object(mapped);
        let dict = writer.pdf.get_dictionary(resources.as_reference()?)?;
        let target = dict.get(b"XObject")?.as_reference().ok();
        let d = if let Some(id) = target {
            writer.pdf.get_dictionary_mut(id)?
        } else {
            writer
                .pdf
                .get_dictionary_mut(resources.as_reference()?)?
                .get_mut(b"XObject")?
                .as_dict_mut()?
        };
        d.set(name.as_bytes(), id);
    }
    let pattern = !dict(r, dict(r, c.source, b"Resources")?, b"Pattern")?.is_empty();
    let mut remaining = c.l.slices;
    for (i, p) in cuts.windows(2).enumerate() {
        let h = p[1] - p[0];
        let (bbox, wrapper) = if pattern {
            let x = -norm[4];
            let y = -norm[5] + height - p[1];
            (
                [x, y, x + width, -norm[5] + height - p[0]],
                format!("q\n{x:.10} {y:.10} {width:.10} {h:.10} re W n\n"),
            )
        } else {
            let mut m = norm;
            m[5] -= height - p[1];
            (
                [0., 0., width, h],
                format!("q\n0 0 {width:.10} {h:.10} re W n\n{}", cm(m)),
            )
        };
        let mut buf = wrapper.into_bytes();
        segments.write(i, &mut buf, &mut remaining)?;
        buf.extend_from_slice(b"\nQ\n");
        let contents = writer.pdf.add_object(Stream::new(
            dictionary! {"Filter"=>"FlateDecode"},
            writer::deflate(&buf)?,
        ));
        let rect = bbox.map(Object::from).to_vec();
        let mut page = dictionary! {"Type"=>"Page","MediaBox"=>rect.clone(),"CropBox"=>rect,"Rotate"=>0,"Resources"=>resources.clone()};
        page.set("Contents", contents);
        #[cfg(feature = "validation")]
        if c.l.remove_text && i == 1 {
            page.remove(b"Contents");
        }
        writer.append(page);
    }
    writer.finish()
}
