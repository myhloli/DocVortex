//! 以真实墨迹和基线验证是否发生由异常膨胀排版框引起的错误合行。
use super::*;
#[derive(Clone, Copy)]
struct Anchor {
    source: usize,
    y: f64,
    b: Box4,
    layout: Box4,
    inflation: f64,
}
struct Band {
    y: f64,
    h: f64,
    b: Box4,
    layout: Box4,
    inflation: f64,
}
/// 使用四分之三分位的墨迹高度代表正文，避免上下标占比影响门限。
fn body(mut heights: Vec<f64>) -> f64 {
    heights.sort_by(f64::total_cmp);
    heights[(3 * heights.len()).div_ceil(4) - 1]
}
/// 已排序分组的基线中位数。
fn center(group: &[Anchor]) -> f64 {
    let n = group.len();
    if n % 2 == 1 {
        group[n / 2].y
    } else {
        (group[n / 2 - 1].y + group[n / 2].y) * 0.5
    }
}
/// 同一候选行按基线重新聚类，单个孤立字形不能证明该行存在错合。
fn bands(mut anchors: Vec<Anchor>, h: f64) -> Vec<Band> {
    anchors.sort_by(|a, b| {
        (a.y, a.b[0], a.source)
            .partial_cmp(&(b.y, b.b[0], b.source))
            .unwrap()
    });
    let mut groups = Vec::<Vec<Anchor>>::new();
    for a in anchors {
        if let Some(last) = groups
            .last_mut()
            .filter(|g| (a.y - center(g)).abs() <= 0.15 * h)
        {
            last.push(a)
        } else {
            groups.push(vec![a])
        }
    }
    groups
        .iter()
        .filter(|g| g.len() >= 2)
        .map(|g| {
            let mut layout = union(g.iter().map(|v| v.layout));
            for i in [1, 3] {
                layout[i] = median(g.iter().map(|a| a.layout[i]).collect())
            }
            Band {
                y: center(g),
                h: body(g.iter().map(|a| height(a.b)).collect()),
                b: union(g.iter().map(|v| v.b)),
                layout,
                inflation: median(g.iter().map(|a| a.inflation).collect()),
            }
        })
        .collect()
}
/// 横线必须在上下墨迹带间且两端均有贯穿竖边，才视为真实单元格分隔。
fn border(r: Region, upper: &Band, lower: &Band) -> bool {
    if r.angle != 0 {
        return false;
    }
    let [x, y, right, _] = r.bbox;
    let tol = 0.15 * upper.h.min(lower.h);
    let lines = &r.page.drawing_lines;
    lines.iter().any(|line| {
        let [a, b, c, d] = line.bbox;
        if line.orientation != Orientation::Horizontal
            || b < y + upper.b[3]
            || d > y + lower.b[1]
            || a > x + upper.b[0].max(lower.b[0])
            || c < x + upper.b[2].min(lower.b[2])
            || a < x - tol
            || c > right + tol
        {
            return false;
        }
        [a, c].iter().all(|&at| {
            lines.iter().any(|l| {
                l.orientation == Orientation::Vertical
                    && l.bbox[1] <= y + upper.b[1]
                    && l.bbox[3] >= y + lower.b[3]
                    && (geo::center(l.bbox)[0] - at).abs() <= tol
            })
        })
    })
}
/// 横向重叠充分、字号相似、墨迹却垂直分离时，再以排版分行或实体边界确认。
fn proven(r: Region, a: &Band, b: &Band, h: f64) -> bool {
    let (s, l) = (a.h.min(b.h), a.h.max(b.h));
    if a.inflation.min(b.inflation) < 2.
        || s < 2. / 3. * l
        || b.y - a.y < l
        || b.b[1] - a.b[3] < 0.1 * s
        || geo::axis_overlap(a.b, b.b, 0, false) < 0.5 * width(a.b).min(width(b.b))
    {
        return false;
    }
    kernel::visual_rows(vec![a.layout, b.layout], vec![0, 1], h).is_some_and(|v| v.len() == 1)
        || border(r, a, b)
}
/// 整表所有成员必须有唯一、有效的墨迹框，且全部字形的方向一致。
fn selected_ink(r: Region, g: &[Glyph]) -> Option<HashMap<usize, Box4>> {
    if g.iter().any(|x| x.writing_angle != Some(0)) {
        return None;
    }
    let ids = g.iter().map(|v| v.source_index).collect::<HashSet<_>>();
    if ids.len() != g.len() {
        return None;
    }
    let mut boxes = HashMap::new();
    for c in &r.page.geometry.chars {
        if !ids.contains(&c.char_idx) {
            continue;
        }
        let b = geo::normalize(c.tight_bbox.flatten(), false)?;
        if boxes
            .insert(c.char_idx, kernel::local_box(b, r.bbox, r.angle)?)
            .is_some()
        {
            return None;
        }
    }
    (boxes.len() == g.len()).then_some(boxes)
}
/// 确认至少一个错误合行后，统一替换纵边，保留排版横向间隔。
pub(super) fn calibrate(region: Region, g: &mut [Glyph], rows: &[Vec<usize>], h: f64) -> bool {
    if !rows.iter().any(|row| row.len() >= 4) {
        return false;
    }
    let Some(ink) = selected_ink(region, g) else {
        return false;
    };
    let anchors = g
        .iter()
        .map(|x| {
            let y = x.origin?[1];
            let b = ink[&x.source_index];
            x.text.chars().any(alnum).then_some(Anchor {
                y,
                b,
                source: x.source_index,
                layout: x.bbox,
                inflation: height(x.bbox) / height(b),
            })
        })
        .collect::<Vec<_>>();
    let heights = anchors
        .iter()
        .flatten()
        .map(|a| height(a.b))
        .collect::<Vec<_>>();
    if heights.len() < 4 {
        return false;
    }
    let base = body(heights);
    for row in rows.iter().filter(|v| v.len() >= 4) {
        let bands = bands(row.iter().filter_map(|&i| anchors[i]).collect(), base);
        if bands
            .iter()
            .enumerate()
            .any(|(i, a)| bands[i + 1..].iter().any(|b| proven(region, a, b, h)))
        {
            for x in g {
                let b = ink[&x.source_index];
                x.bbox[1] = b[1];
                x.bbox[3] = b[3]
            }
            return true;
        }
    }
    false
}
