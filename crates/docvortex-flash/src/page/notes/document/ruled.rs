//! 分隔线与页码锚定的页边内容，表格横线和图形内部线条不充当正文边界。
use super::*;

/// 只允许未落入固定容器、未与表体横轨连通的线条作为分隔线。
fn free(p: &Prepared, v: &View, r: Rule) -> bool {
    let b = expand(r.original_bbox, r.width.max(1.));
    !v.table_line(r)
        && !p.fixed.iter().any(|block| {
            matches!(
                block["type"].as_str(),
                Some("table" | "image" | "equation" | "code")
            ) && geo::clip(bbox(block), p.size).is_some_and(|a| intersects(b, a))
        })
}
/// 从已经有上方文字证据的通栏线中，选最靠近顶部的一条。
fn top(p: &Prepared, v: &View, boxes: &[Box4]) -> Option<f64> {
    let [w, h] = v.size;
    v.axes
        .iter()
        .filter(|r| {
            r.y() <= 0.15 * h
                && width(r.bbox) >= 0.6 * w
                && boxes.iter().any(|b| b[3] <= r.y())
                && free(p, v, **r)
        })
        .map(Rule::y)
        .min_by(f64::total_cmp)
}
/// 在页码自身的方向重建所有表格线，防止窄栏正文误入页眉。
pub(super) fn separator(p: &Prepared, a: i32, boxes: &[Box4]) -> Option<f64> {
    let v = View::at(&p.lines, p.size, &p.tables, &p.drawings, a)?;
    top(p, &v, boxes)
}
/// 页边分隔线以所有文本的主方向为准，待归类的集合只含尚未认领的行。
fn dominant(p: &Prepared) -> Option<View<'_>> {
    if p.drawings.is_empty() || p.lines.iter().all(|l| l.semantic_type.is_some()) {
        return None;
    }
    let mut totals = BTreeMap::new();
    for l in &p.lines {
        let b = l.local(p.size);
        *totals.entry(l.angle).or_insert(0.) += width(b).max(0.1) * l.height(b);
    }
    let angle = totals.into_iter().min_by(|a, b| b.1.total_cmp(&a.1))?.0;
    View::at(&p.lines, p.size, &p.tables, &p.drawings, angle)
}
/// 在正文支持的分隔线上方保护明显大于正文的带编号章节题名。
pub(crate) fn header(p: &mut Prepared) {
    let Some(v) = dominant(p) else { return };
    let a = v.angle;
    let ink = |l: &Item| geo::rotate(l.ink(), p.size, a);
    let boxes = p
        .lines
        .iter()
        .filter(|l| {
            l.angle == a
                && matches!(
                    l.semantic_type.as_deref(),
                    None | Some("header" | "page_number")
                )
        })
        .map(ink)
        .collect::<Vec<_>>();
    let Some(y) = top(p, &v, &boxes) else { return };
    if v.rows.is_empty() {
        return;
    }
    let em = median(v.rows.iter().map(|r| r.line.height(ink(r.line))).collect());
    if !v.rows.iter().any(|r| cy(ink(r.line)) >= y + em) {
        return;
    }
    let scale = median(
        v.rows
            .iter()
            .map(|r| r.line.canonical(ink(r.line)))
            .collect(),
    );
    for l in p
        .lines
        .iter_mut()
        .filter(|l| l.angle == a && l.semantic_type.is_none() && !l.caption_start)
    {
        let b = ink(l);
        if b[3] > y {
            continue;
        }
        if l.canonical(b) >= 1.5 * scale {
            if l.numbered_heading_start {
                l.semantic_type = Some("paragraph_title".into());
                l.structural_title = true;
                l.explicit_section_title = true;
            }
        } else {
            l.semantic_type = Some("header".into())
        }
    }
}
/// 单条短线必须被唯一靠右栏支撑，其下是连续、缩小且左缘稳定的小字。
fn single(rule: Box4, rows: &[Row], lanes: &[Lane], em: f64, selected: &mut BTreeSet<usize>) {
    let matching = lanes
        .iter()
        .filter(|l| {
            let overlap = (rule[2].min(l.right) - rule[0].max(l.left)).max(0.);
            overlap / width(rule).max(0.1) >= 0.8 && (l.left..=l.right).contains(&cx(rule))
        })
        .collect::<Vec<_>>();
    let [lane] = matching.as_slice() else { return };
    if lanes.len() > 1
        && lane.left
            < lanes
                .iter()
                .map(|l| l.left)
                .fold(f64::NEG_INFINITY, f64::max)
                - em
    {
        return;
    }
    let mut below = rows
        .iter()
        .copied()
        .filter(|r| {
            !selected.contains(&r.i)
                && r.b[1] >= rule[3]
                && r.b[0] >= lane.left - 0.5 * em
                && r.b[2] <= lane.right + 0.5 * em
        })
        .collect::<Vec<_>>();
    sort(&mut below);
    let Some(first) = below.first() else { return };
    if first.b[1] - rule[3] > em || first.h > 0.9 * em {
        return;
    }
    let len = 1 + below
        .windows(2)
        .take_while(|w| {
            w[1].b[1] - w[0].b[3] <= em && w[1].b[3] - first.b[1] <= 5. * em && w[1].h <= 0.9 * em
        })
        .count();
    if (2..=8).contains(&len) && trailing::aligned(&below[..len], em) {
        selected.extend(below[..len].iter().map(|r| r.i))
    }
}
/// 先检查双线之间的一到三条居中文字，再检查单条分隔线下的连续小字。
pub(crate) fn footer(p: &mut Prepared) {
    let Some(v) = dominant(p) else { return };
    if v.rows.is_empty() {
        return;
    }
    let [w, h] = v.size;
    let rules = v
        .axes
        .iter()
        .filter(|r| r.y() >= 0.85 * h && width(r.bbox) >= 0.2 * w && free(p, &v, **r))
        .map(|r| r.bbox)
        .collect::<Vec<_>>();
    if rules.is_empty() {
        return;
    }
    let em = median(v.rows.iter().map(|r| r.h).collect());
    let lanes = lines::lanes::infer(&v.rows, w, em, false)
        .into_iter()
        .filter(|l| !l.span)
        .collect::<Vec<_>>();
    let mut ids = BTreeSet::new();
    for (i, &a) in rules.iter().enumerate() {
        for &b in &rules[i + 1..] {
            if !(2. * em..=6. * em).contains(&(b[1] - a[3])) || axis_overlap(a, b, 0, true) < 0.9 {
                continue;
            }
            let (x, r) = (a[0].max(b[0]), a[2].min(b[2]));
            let inside = v
                .rows
                .iter()
                .filter(|line| {
                    line.b[1] >= a[3]
                        && line.b[3] <= b[1]
                        && line.b[0] >= x - 0.5 * em
                        && line.b[2] <= r + 0.5 * em
                })
                .collect::<Vec<_>>();
            if (1..=3).contains(&inside.len())
                && inside
                    .iter()
                    .all(|row| (cx(row.b) - (x + r) * 0.5).abs() <= 0.15 * (r - x).max(0.1))
            {
                ids.extend(inside.iter().map(|l| l.i));
                break;
            }
        }
    }
    for b in rules {
        single(b, &v.rows, &lanes, em, &mut ids)
    }
    for i in ids {
        p.lines[i].semantic_type = Some("footer".into())
    }
}
/// 已有可信页眉分隔线时，只有垂直边和页码底部横线闭合的框允许向外扩展。
fn outward(p: &Prepared, i: usize, a: i32, b: Box4) -> Option<f64> {
    let above = p
        .lines
        .iter()
        .enumerate()
        .filter(|(j, l)| {
            *j != i
                && l.angle == a
                && matches!(l.semantic_type.as_deref(), Some("header" | "page_number"))
        })
        .map(|(_, l)| l.local(p.size))
        .filter(|r| r[3] <= b[1])
        .collect::<Vec<_>>();
    if !above.is_empty()
        && let Some(y) = separator(p, a, &above).filter(|y| *y < b[1])
    {
        let rules = axes(&p.drawings, p.size, a);
        let framed = rules.iter().any(|r| {
            r.orientation == Orientation::Vertical
                && (r.bbox[1] - y).abs() <= 1.
                && r.bbox[3] >= b[3]
        }) && rules.iter().any(|r| {
            r.orientation == Orientation::Horizontal
                && (r.bbox[0]..=r.bbox[2]).contains(&cx(b))
                && (0.0..=height(b)).contains(&(r.bbox[1] - b[3]))
        });
        return framed.then_some(y);
    }
    Some(b[1])
}
/// 页码之外或和它同排的小行、图形采用相同的页眉页脚边界。
pub(crate) fn outer(p: &mut Prepared) {
    for i in 0..p.lines.len() {
        let line = &p.lines[i];
        if line.semantic_type.as_deref() != Some("page_number") {
            continue;
        }
        let a = line.angle;
        let h = size(p, a)[1];
        if h <= 0. {
            continue;
        }
        let b = line.local(p.size);
        let y = cy(b) / h;
        let (role, limit) = if y <= 0.3 {
            let Some(limit) = outward(p, i, a, b) else {
                continue;
            };
            ("header", limit)
        } else if y >= 0.7 {
            ("footer", b[3])
        } else {
            continue;
        };
        let fits = |r: Box4| {
            (if role == "header" {
                r[3] <= limit
            } else {
                r[1] >= limit
            }) || axis_overlap(r, b, 1, true) >= 0.5 && height(r) <= 0.15 * h
        };
        for l in &mut p.lines {
            if l.semantic_type.is_none() && l.angle == a && fits(l.local(p.size)) {
                l.semantic_type = Some(role.into())
            }
        }
        for v in &mut p.fixed {
            if v["type"] == "image"
                && angle(v) == a
                && geo::clip(bbox(v), p.size).is_some_and(|r| fits(geo::rotate(r, p.size, a)))
            {
                v["type"] = role.into()
            }
        }
    }
}
