//! 页脚注后的独立小字与首页版权声明。必须同时满足正文支撑、几何分离和未被容器认领。
use super::*;
/// 左边界分散过大时保留原有分组。
pub(super) fn aligned(rows: &[Row], em: f64) -> bool {
    let (lo, hi) = rows
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), r| {
            (l.min(r.b[0]), h.max(r.b[0]))
        });
    hi - lo <= 0.75 * em
}
/// 从相同方向且仍为页脚注的源行构造一个待检查锚点。
fn anchor<'a>(
    p: &'a Prepared,
    indices: &Ids,
    by_id: &HashMap<i64, usize>,
) -> Option<(Box4, Vec<Row<'a>>)> {
    let rows = indices
        .iter()
        .filter_map(|id| by_id.get(id))
        .filter(|&&i| p.lines[i].semantic_type.as_deref() == Some("page_footnote"))
        .map(|&i| Row::at(i, &p.lines[i], p.size))
        .collect::<Vec<_>>();
    let a = rows.first()?.line.angle;
    if rows.iter().any(|r| r.line.angle != a) {
        return None;
    }
    Some((union(rows.iter().map(|r| r.b))?, rows))
}
/// 先验证脚注投影内的正文样本，再判断下方小字与前一条脚注之间是否存在独立段间距。
fn members(p: &Prepared, b: Box4, anchor: &[Row]) -> Vec<usize> {
    let a = anchor[0].line.angle;
    let [w, h] = size(p, a);
    if w <= 0. || h <= 0. || b[3] < 0.75 * h {
        return vec![];
    }
    let free = p
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.angle == a && l.semantic_type.is_none())
        .map(|(i, l)| Row::at(i, l, p.size))
        .collect::<Vec<_>>();
    let body = free
        .iter()
        .filter(|r| {
            r.b[3] <= b[1]
                && r.width() >= 0.3 * w
                && (0.1 * h..=0.94 * h).contains(&cy(r.b))
                && axis_overlap(b, r.b, 0, true) >= 0.2
        })
        .map(|r| r.h)
        .collect::<Vec<_>>();
    if body.len() < 3 || free.iter().any(|r| r.b[1] <= b[3] && b[3] < r.b[3]) {
        return vec![];
    }
    let em = median(body);
    let mut rows = free
        .into_iter()
        .filter(|r| r.b[1] > b[3])
        .collect::<Vec<_>>();
    if !(1..=3).contains(&rows.len()) {
        return vec![];
    }
    sort(&mut rows);
    let r = union(rows.iter().map(|v| v.b)).unwrap();
    if rows[0].b[1] < 0.82 * h
        || r[0] < b[0] - 0.5 * em
        || r[2] > b[2] + 0.5 * em
        || (r[0] - b[0]).abs() > em
        || !aligned(&rows, em)
        || width(r) > 0.6 * w
        || height(r) > 4. * em
        || rows.iter().any(|l| l.h > 0.95 * em)
    {
        return vec![];
    }
    let Some(last) = anchor
        .iter()
        .filter(|v| axis_overlap(v.b, r, 0, true) >= 0.2)
        .max_by(|l, r| l.cmp(r))
    else {
        return vec![];
    };
    let limit = (1.25 * em).max(0.01 * h);
    let gap = last.gap(rows[0]);
    if gap <= limit || gap > 3. * em || rows.windows(2).any(|pair| pair[0].gap(pair[1]) > limit) {
        return vec![];
    }
    let original = union(rows.iter().map(|r| r.line.bbox)).unwrap();
    if p.fixed
        .iter()
        .any(|v| geo::clip(bbox(v), p.size).is_some_and(|c| intersects(original, c)))
    {
        return vec![];
    }
    rows.into_iter().map(|r| r.i).collect()
}
/// 先处理最靠下的脚注组，避免后续组重复认领同一页脚。
pub(crate) fn after(p: &mut Prepared) {
    if p.groups.is_empty() {
        return;
    }
    let source = p
        .lines
        .iter()
        .enumerate()
        .map(|(i, l)| (l.source_index, i))
        .collect::<HashMap<_, _>>();
    let mut order = p
        .groups
        .iter()
        .enumerate()
        .filter_map(|(n, ids)| anchor(p, ids, &source).map(|(b, _)| (n, b[3])))
        .collect::<Vec<_>>();
    order.sort_by(|a, b| b.1.total_cmp(&a.1));
    for (n, _) in order {
        if let Some((b, rows)) = anchor(p, &p.groups[n], &source) {
            for i in members(p, b, &rows) {
                p.lines[i].semantic_type = Some("footer".into())
            }
        }
    }
}
/// 多页文档首页允许单独的出版声明和居中页脚，正文过少或插图相交时保持原样。
pub(crate) fn first(pages: &mut [Prepared]) {
    if pages.len() < 2 {
        return;
    }
    let p = &mut pages[0];
    let [w, h] = p.size;
    if w <= 0. || h <= 0. {
        return;
    }
    let body = p
        .lines
        .iter()
        .filter(|l| {
            l.semantic_type.is_none()
                && l.angle == 0
                && width(l.bbox) >= 0.3 * w
                && (0.1 * h..=0.94 * h).contains(&cy(l.bbox))
        })
        .map(|l| (l.bbox, l.height(l.bbox)))
        .collect::<Vec<_>>();
    if body.len() < 4 {
        return;
    }
    let em = median(body.iter().map(|r| r.1).collect());
    let copyright = p
        .lines
        .iter()
        .filter(|l| {
            l.semantic_type.is_none()
                && l.angle == 0
                && l.bbox[1] >= 0.92 * h
                && re!(r"(?i)(?:©|copyright).*\bpublish").is_match(&l.text)
        })
        .map(|l| cy(l.bbox))
        .collect::<Vec<_>>();
    if let [y] = copyright.as_slice() {
        let rows = p
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| {
                l.semantic_type.is_none() && l.angle == 0 && (cy(l.bbox) - y).abs() <= 0.3 * em
            })
            .map(|(i, l)| Row::at(i, l, p.size))
            .collect::<Vec<_>>();
        let b = union(rows.iter().map(|r| r.b)).unwrap();
        if width(b) <= 0.6 * w
            && body
                .iter()
                .map(|(r, _)| r[3])
                .filter(|&v| v < b[1])
                .max_by(f64::total_cmp)
                .is_some_and(|v| b[1] - v >= 0.5 * em)
            && rows.iter().all(|r| r.h <= em)
        {
            for i in rows.iter().map(|r| r.i).collect::<Vec<_>>() {
                p.lines[i].semantic_type = Some("footer".into())
            }
        }
    }
    let bottom = body
        .iter()
        .map(|(b, _)| b[3])
        .fold(f64::NEG_INFINITY, f64::max);
    if bottom < 0.7 * h {
        return;
    }
    let ids = p
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| {
            l.semantic_type.is_none()
                && l.angle == 0
                && l.bbox[1] >= 0.94 * h
                && width(l.bbox) <= 0.6 * w
                && l.height(l.bbox) <= 0.95 * em
                && l.bbox[1] - bottom >= 1.5 * em
                && !p
                    .fixed
                    .iter()
                    .filter_map(bbox)
                    .any(|b| intersects(l.bbox, b))
        })
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    if let Some(b) = union(ids.iter().map(|&i| p.lines[i].bbox)) {
        let center = ids.iter().map(|&i| cy(p.lines[i].bbox));
        let span =
            center.clone().fold(f64::NEG_INFINITY, f64::max) - center.fold(f64::INFINITY, f64::min);
        if width(b) <= 0.6 * w && (cx(b) - 0.5 * w).abs() <= 0.08 * w && span <= 0.4 * em {
            for i in ids {
                p.lines[i].semantic_type = Some("footer".into())
            }
        }
    }
}
