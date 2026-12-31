//! 以页面原生字符和对象确定不可切区域，在软保护阶段另给字符留一像素余量。
use super::*;
pub type Ranges = Vec<[usize; 2]>;
pub struct Protection {
    pub hard: Ranges,
    pub padded: Ranges,
}

/// 偶数项的中位数字号取中心两值的均值。
fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable_by(f64::total_cmp);
    Some((values[(values.len() - 1) / 2] + values[values.len() / 2]) * 0.5)
}
/// 让大号标题与下方靠近、对齐的第一行共同参与保护。
fn headings(chars: &[Char]) -> Result<Vec<Box4>> {
    let mut output = Vec::new();
    let Some(body) = median(
        chars
            .iter()
            .filter(|v| v.font.size > 0. && !v.text.trim().is_empty())
            .map(|v| v.font.size)
            .collect(),
    ) else {
        return Ok(output);
    };
    let mut lines = get_lines_from_chars(chars, 0.7, 0.1)?;
    lines.sort_by(|a, b| {
        a.bbox[1]
            .total_cmp(&b.bbox[1])
            .then(a.bbox[0].total_cmp(&b.bbox[0]))
    });
    for line in &lines {
        let Some(font) = median(
            line.spans
                .iter()
                .filter(|s| !s.text.trim().is_empty())
                .map(|s| s.font.size)
                .collect(),
        ) else {
            continue;
        };
        if font < body * 1.1 {
            continue;
        }
        let a = line.bbox;
        let start = lines.partition_point(|v| v.bbox[1] < a[3]);
        for b in lines[start..]
            .iter()
            .map(|v| v.bbox)
            .take_while(|v| v[1] <= a[3] + font * 3.)
        {
            if b[1] > a[1] && (a.overlap_x(b) > 0. || (a[0] - b[0]).abs() <= body * 4.) {
                output.push(a.merge(b).0);
                break;
            }
        }
    }
    Ok(output)
}
/// 整页由多块紧邻的宽位图铺成时，保留块内的行间隙给像素分析。
fn tiled(images: &[Box4], [w, h]: Size) -> bool {
    let mut spans = images
        .iter()
        .filter(|b| b[2] - b[0] >= w * 0.9)
        .map(|b| [b[1].max(0.), b[3].min(h)])
        .collect::<Vec<_>>();
    let threshold = h * 0.85;
    if spans.len() < 2 || !spans.iter().all(|[a, b]| a < b && b - a < threshold) {
        return false;
    }
    spans.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut gap = 0.;
    for pair in spans.windows(2) {
        let g = pair[1][0] - pair[0][1];
        if g.abs() > 2. {
            return false;
        }
        gap += g.max(0.)
    }
    spans.last().unwrap()[1] - spans[0][0] - gap >= threshold
}
/// 过滤背景、长竖线和已有文字保护的宽框。
fn protect_path([x, y, r, b]: Box4, [w, h]: Size, chars: &[Box4]) -> bool {
    let (dx, dy) = (r - x, b - y);
    if dx >= w * 0.95 && dy >= h * 0.95
        || dx <= 2. && (dy > w * 3. || ((x <= 4. || r >= w - 4.) && dy > 100.))
    {
        return false;
    }
    if dy > w * 0.5 || (dx >= w * 0.35 && dy > 40.) {
        let start = chars.partition_point(|v| v[1] < y);
        if chars[start..]
            .iter()
            .take_while(|v| v[1] < b)
            .filter(|v| x <= v[0] && v[2] <= r && v[3] <= b)
            .nth(2)
            .is_some()
        {
            return false;
        }
    }
    true
}
/// 以半开像素区间向外取整，舍弃页面外部的原生对象。
fn pixels(boxes: &[Box4], grid: Grid, pad: usize) -> Result<Ranges> {
    let Grid { scale: s, w, h } = grid;
    let mut ranges = Vec::new();
    for &[x, y, r, b] in boxes {
        if ![x, y, r, b].iter().all(|v| v.is_finite()) {
            return Err(invalid("Invalid native PDF object geometry"));
        }
        if r <= 0. || x * s >= w as f64 || b <= 0. || y * s >= h as f64 {
            continue;
        }
        let a = ((y * s).floor() as usize).saturating_sub(pad);
        let e = ((b * s).ceil() + pad as f64).clamp(0., h as f64) as usize;
        if a < e {
            ranges.push([a, e])
        }
    }
    Ok(ranges)
}
/// 严格重叠才合并，保留相邻字符框的公共切点。
fn merge(mut ranges: Ranges, max: usize) -> Result<Ranges> {
    ranges.sort_unstable();
    let mut merged: Ranges = Vec::new();
    for [a, b] in ranges {
        if let Some(prev) = merged.last_mut()
            && a < prev[1]
        {
            prev[1] = prev[1].max(b)
        } else {
            merged.push([a, b])
        }
    }
    if merged.len() > max {
        return Err(limit("PDF native protection budget exceeded"));
    }
    Ok(merged)
}
/// 在进入像素规划前检查整页字符和嵌套深度，文字与图形采用不同外边距。
pub fn collect(
    doc: &PdfDocument,
    index: usize,
    grid: Grid,
    upper: f64,
    max: usize,
) -> Result<Protection> {
    if doc.page_char_count(index).map_err(read_error)? > max {
        return Err(limit("PDF native character budget exceeded"));
    }
    let images = {
        let page = doc.page(index).map_err(read_error)?;
        let nodes = page.page_nodes(16).map_err(read_error)?;
        if nodes.len() > max
            || nodes
                .iter()
                .any(|n| n.kind() == raw::NodeKind::Form && n.depth >= 14)
        {
            return Err(limit("PDF native object/depth budget exceeded"));
        }
        page.get_image_bboxes()?
    };
    let mut geo = doc.get_page_chars_with_geometry(index, false)?;
    geo.chars.retain(|c| c.text_render_mode != Some(3));
    let mut chars: Vec<Box4> = geo
        .chars
        .iter()
        .filter(|c| !c.text.trim().is_empty())
        .map(|c| {
            geo.loose_bboxes
                .get(&c.char_idx)
                .copied()
                .unwrap_or(c.bbox.0)
        })
        .collect();
    chars.sort_by(|a, b| a[1].total_cmp(&b[1]));
    let mut boxes = headings(&geo.chars)?;
    let size = doc.page_size(index).map_err(read_error)?;
    let across = geo.chars.len() < 10 && tiled(&images, size);
    boxes.extend(
        images
            .into_iter()
            .filter(|b| (!across || b[2] - b[0] < size[0] * 0.9) && b[3] - b[1] <= upper),
    );
    boxes.extend(
        doc.get_page_path_infos(index)?
            .into_iter()
            .filter(|p| (p.fill_visible || p.stroke_visible) && protect_path(p.bbox, size, &chars))
            .map(|p| p.bbox),
    );
    let mut strict = pixels(&chars, grid, 0)?;
    strict.extend(pixels(&boxes, grid, 1)?);
    Ok(Protection {
        hard: merge(strict, max)?,
        padded: merge(pixels(&chars, grid, 1)?, max)?,
    })
}
