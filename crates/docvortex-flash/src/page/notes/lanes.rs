//! 栏内横线下的页脚注须同时具备对齐、缩小、间距与连续性证据。
use super::*;
/// 至少六个小写字母的墨迹才足以估计正文 x 高度。
fn lowercase(l: &Item) -> Option<f64> {
    let heights = l
        .chars
        .iter()
        .filter(|c| c.text.len() == 1 && c.text.as_bytes()[0].is_ascii_lowercase())
        .filter_map(|c| geo::normalize(c.tight_bbox.flatten(), false))
        .map(height)
        .collect::<Vec<_>>();
    (heights.len() >= 6).then(|| median(heights))
}
/// 同字号但墨迹较小的单行注释还要验证页底通栏线、编号空槽和正文间隔。
fn single(l: &Item, above: &[Row], b: Box4, [w, h]: Size, em: f64) -> bool {
    if width(b) < 0.7 * w
        || cy(b) < 0.8 * h
        || l.dominant_font_weight.unwrap_or(400.) >= 600.
        || (l.bbox[0] - b[0]).abs() > em
        || width(l.bbox) > 0.7 * width(b)
        || above.len() < 3
        || above.iter().any(|r| l.bbox[1] - r.b[3] < 0.75 * em)
    {
        return false;
    }
    let Some(marker) = re!(r"^\s*\d{1,3}[.)]\s+").find(&l.text) else {
        return false;
    };
    let n = marker.as_str().trim_matches(ucd::is_space).chars().count();
    let mut visible = l
        .chars
        .iter()
        .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty())
        .map(|c| geo::normalize(c.tight_bbox.flatten(), false));
    let Some(boxes) = visible.by_ref().take(n).collect::<Option<Vec<_>>>() else {
        return false;
    };
    let Some(following) = visible.next().flatten() else {
        return false;
    };
    let mark = union(boxes).unwrap();
    if width(mark) > 1.5 * em || following[0] - mark[2] < 0.5 * em {
        return false;
    }
    let body = above
        .iter()
        .filter_map(|r| lowercase(r.line))
        .collect::<Vec<_>>();
    body.len() >= 3 && lowercase(l).is_some_and(|v| v <= 0.85 * median(body))
}
/// 独立编号和缩小的正文必须在同一行，才能代替整栏左对齐的证据。
fn numbered(rows: &[Row], b: Box4, em: f64, body: f64) -> bool {
    rows.iter().any(|a| {
        a.line.note_marker_value.is_some()
            && (a.b[0] - b[0]).abs() <= 0.5 * em
            && (0.0..=3. * em).contains(&(a.b[1] - b[3]))
            && a.width() <= 1.25 * em
            && rows.iter().any(|r| {
                r.i != a.i
                    && (0.0..=2. * em).contains(&(r.b[0] - a.b[2]))
                    && r.width() >= 4. * em
                    && axis_overlap(a.b, r.b, 1, true) >= 0.6
                    && r.h <= 0.9 * body
            })
    })
}
/// 极短横线的上方要有完整空隙，且首行必须存在编号或悬挂空槽。
fn short(rows: &[Row], index: usize, b: Box4, em: f64, page_em: f64) -> bool {
    let a = rows[index];
    let above = rows[..index]
        .iter()
        .filter(|r| r.b[1] < b[1])
        .collect::<Vec<_>>();
    let reference = page_em.max(if above.is_empty() {
        0.
    } else {
        median(above.iter().map(|r| r.h).collect())
    });
    let numbered = a.line.footnote_marker_start
        || rows.iter().any(|v| {
            v.width() <= 1.5 * em
                && (v.b[0] - b[0]).abs() <= 0.5 * em
                && (0.0..=1.5 * em).contains(&(a.b[0] - v.b[2]))
                && axis_overlap(v.b, a.b, 1, true) >= 0.6
        });
    (numbered || (em..=2.25 * em).contains(&(a.b[0] - b[0])))
        && reference > 0.
        && a.h <= 0.9 * reference
        && above
            .iter()
            .all(|r| r.b[3] <= b[1] - 0.25 * reference && a.b[1] - r.b[3] >= 0.75 * reference)
}
/// 通栏分隔线需要足够多正文参照。普通高度的注释须有悬挂续行或可测的墨迹缩小。
fn column(rows: &[Row], index: usize, b: Box4, em: f64, page_em: f64, size: Size) -> bool {
    let heights = rows
        .iter()
        .filter(|r| r.b[3] <= b[1] + 0.5 * em)
        .map(|r| r.h)
        .collect::<Vec<_>>();
    if heights.len() < 3 {
        return false;
    }
    let body = page_em.max(median(heights));
    let a = rows[index];
    if a.h <= 0.95 * body {
        return true;
    }
    let above = rows[..index]
        .iter()
        .copied()
        .filter(|r| r.b[3] <= b[1])
        .collect::<Vec<_>>();
    if single(a.line, &above, b, size, body) {
        return true;
    }
    if width(b) < 0.7 * size[0]
        || cy(b) < 0.75 * size[1]
        || a.line.dominant_font_weight.unwrap_or(400.) >= 600.
        || a.h > 1.25 * body
    {
        return false;
    }
    let left = rows[index + 1..]
        .iter()
        .filter(|r| (a.b[1] + 0.5 * em..=a.b[3] + 3. * em).contains(&r.b[1]))
        .map(|r| r.b[0])
        .collect::<Vec<_>>();
    if left.len() < 2 {
        return false;
    }
    let x = median(left.clone());
    let prefix = a.line.source_bbox.unwrap_or(a.b);
    let marker = width(prefix) <= 1.5 * em
        && (prefix[0] - b[0]).abs() <= em
        && (0.5 * em..=2. * em).contains(&(x - prefix[2]))
        || rows.iter().any(|r| {
            r.width() <= 1.5 * em
                && (r.b[0] - b[0]).abs() <= em
                && (0.0..=2. * em).contains(&(a.b[0] - r.b[2]))
                && axis_overlap(r.b, a.b, 1, true) >= 0.8
        });
    marker
        && left.iter().filter(|&&v| (v - x).abs() <= 0.3 * em).count() >= 2
        && above.iter().all(|r| a.b[1] - r.b[3] >= 0.75 * body)
}
/// 左对齐、居中短线、通栏线分别核验，续行止于下一条有效分隔线之前。
pub(crate) fn members(
    lane: &Lane,
    b: Box4,
    size: Size,
    page_em: f64,
    reference: f64,
    allow: bool,
    below: Option<f64>,
) -> Ids {
    let mut rows = lane
        .rows
        .iter()
        .copied()
        .filter(|r| r.line.semantic_type.is_none())
        .collect::<Vec<_>>();
    if rows.is_empty()
        || rows
            .iter()
            .any(|r| r.line.caption_start && (b[1]..=b[3] + 3. * r.h).contains(&r.b[1]))
    {
        return Ids::new();
    }
    sort(&mut rows);
    let [w, h] = size;
    let lane_w = (lane.right - lane.left).max(0.1).max(reference);
    let em = median(rows.iter().map(|r| r.h).collect());
    let rw = width(b).max(0.);
    let small = rw < (4. * em).max(0.04 * w);
    if small && rw < (2. * em).max(0.08 * lane_w) {
        return Ids::new();
    }
    let wide = rows
        .iter()
        .filter(|r| r.b[3] <= b[1] && r.width() >= 0.35 * lane_w)
        .map(|r| r.h)
        .collect::<Vec<_>>();
    let body = em
        .max(page_em)
        .max(if wide.len() >= 3 { median(wide) } else { 0. });
    let strict =
        (b[0] - lane.left).abs() <= (2. * em).max(0.04 * lane_w) || numbered(&rows, b, em, body);
    let relaxed = b[0] < lane.left && lane.left - b[0] <= 2.25 * em;
    let center = !lane.span
        && cy(b) >= 0.7 * h
        && (0.35 * lane_w..=0.7 * lane_w).contains(&rw)
        && (cx(b) - 0.5 * (lane.left + lane.right)).abs() <= 0.08 * lane_w;
    if !strict && !relaxed && !center {
        return Ids::new();
    }
    let regular = cy(b) >= (if small { 0.55 } else { 0.7 }) * h && rw <= 0.65 * lane_w;
    let whole = allow
        && !lane.span
        && (0.65 * lane_w..=1.05 * lane_w).contains(&rw)
        && (b[2] - lane.right).abs() <= (2. * em).max(0.05 * lane_w);
    if !regular && !whole && !center {
        return Ids::new();
    }
    let Some(index) = rows.iter().position(|r| {
        axis_overlap(r.b, b, 0, false) > 0. && r.width() >= 2. * em && r.b[1] - b[3] >= -0.5 * em
    }) else {
        return Ids::new();
    };
    let a = rows[index];
    if below.is_some_and(|y| a.b[1] >= y) || a.b[1] - b[3] > (3. * em).max(0.035 * h) {
        return Ids::new();
    }
    if regular
        && rows[..index]
            .iter()
            .any(|r| r.b[1] < cy(b) && cy(b) < r.b[3] && axis_overlap(r.b, b, 0, true) >= 0.5)
        || small && (!strict || !short(&rows, index, b, em, page_em))
        || whole && !column(&rows, index, b, em, page_em, size)
    {
        return Ids::new();
    }
    let mut out = vec![a];
    for &r in &rows[index + 1..] {
        if axis_overlap(a.b, r.b, 0, true) < 0.5 {
            continue;
        }
        if below.is_some_and(|y| r.b[1] >= y)
            || out.last().unwrap().gap(r) > (1.25 * em).max(0.01 * h)
        {
            break;
        }
        out.push(r)
    }
    let base = em.max(page_em);
    if relaxed
        && !strict
        && (out.len() < 2 || a.h > 0.9 * base || axis_overlap(b, a.b, 0, false) / rw.max(0.1) < 0.8)
    {
        return Ids::new();
    }
    if center
        && (out.len() < 2
            || median(out.iter().map(|v| v.h).collect()) > 0.9 * base
            || rows[..index].iter().any(|r| {
                r.b[1] < b[1]
                    && axis_overlap(b, r.b, 0, false) >= 0.2 * rw.min(r.width().max(0.1))
                    && r.b[3] > b[1] - 0.75 * base
            }))
    {
        return Ids::new();
    }
    out.iter().map(|r| r.line.source_index).collect()
}
/// 参考栏宽可以延伸到相邻稳定栏的栏间空隙，跨栏行不参与。
pub(super) fn reference(lane: &Lane, lanes: &[Lane], em: f64) -> f64 {
    let w = (lane.right - lane.left).max(0.1);
    if lane.span || lane.rows.len() < 3 {
        return w;
    }
    lanes
        .iter()
        .filter(|r| !r.span && r.rows.len() >= 3 && r.left > lane.left)
        .map(|r| r.left)
        .reduce(f64::min)
        .map_or(w, |x| w.max(x - lane.left - (0.75 * em).max(6.)))
}
