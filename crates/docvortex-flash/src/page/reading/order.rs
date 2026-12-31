//! 按转正后的局部坐标排页眉页脚、同栏重叠片段和顶部标题。
use super::*;
/// 只接受周期表下方且横向完全错开的短页码。
fn side_number(v: &Assembled, b: Box4, last: f64, [w, h]: Size) -> bool {
    if v.kind() != "text" || v.angle() != 0 {
        return false;
    }
    let a = v.bbox();
    if a[1] < (0.92 * h).max(last)
        || width(a) > 0.025 * w
        || !(a[2] < (0.1 * w).min(b[0] - 0.02 * w) || a[0] > (0.9 * w).max(b[2] + 0.02 * w))
    {
        return false;
    }
    let n = v.text().chars().filter(|&c| !ucd::is_space(c));
    (1..=4).contains(&n.clone().count()) && n.into_iter().all(ucd::is_decimal)
}
/// 分开页眉、正文和页脚，页码按所在半页选择归属。
pub(super) fn split(bs: &[Assembled], size: Size) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let period = union(
        bs.iter()
            .filter(|v| v.flag("_verified_period_table"))
            .map(Assembled::bbox),
    );
    let last = bs
        .iter()
        .filter(|v| {
            !matches!(
                v.kind(),
                "header" | "footer" | "page_number" | "page_footnote"
            )
        })
        .map(|v| v.bbox()[1])
        .reduce(f64::max)
        .unwrap_or(0.);
    let (mut top, mut body, mut bottom) = (vec![], vec![], vec![]);
    for (i, v) in bs.iter().enumerate() {
        if v.kind() == "header"
            || v.kind() == "page_number" && geo::center(v.bbox())[1] <= size[1] * 0.5
        {
            top.push(i)
        } else if matches!(v.kind(), "footer" | "page_footnote" | "page_number")
            || period.is_some_and(|b| side_number(v, b, last, size))
        {
            bottom.push(i)
        } else {
            body.push(i)
        }
    }
    (top, body, bottom)
}
/// 页脚注自成阅读区域，普通边缘项按基线成行，再从局部左侧依次输出。
pub(crate) fn marginal(bs: &[Assembled], size: Size, ids: Vec<usize>) -> Vec<usize> {
    let (notes, mut rest): (Vec<_>, Vec<_>) = ids
        .into_iter()
        .partition(|&i| bs[i].kind() == "page_footnote");
    let mut out = if notes.len() < 2 {
        notes
    } else {
        let boxes = notes
            .iter()
            .map(|&i| Some(bs[i].bbox()))
            .collect::<Vec<_>>();
        xycut::order(&boxes, Default::default())
            .into_iter()
            .map(|i| notes[i])
            .collect()
    };
    if rest.len() < 2 {
        out.extend(rest);
        return out;
    }
    let key = |i: usize| geo::rotate(bs[i].bbox(), size, bs[i].direction());
    let y = |i: usize| geo::center(key(i))[1];
    let center = |v: &Vec<usize>| exact_mean(&v.iter().copied().map(y).collect::<Vec<_>>());
    let mut hs = rest
        .iter()
        .flat_map(|&i| bs[i].heights())
        .collect::<Vec<_>>();
    hs.sort_by(f64::total_cmp);
    let h = hs.get(hs.len() / 2).copied().unwrap_or(1.);
    rest.sort_by(|&i, &j| y(i).total_cmp(&y(j)));
    let mut rows = Groups::new();
    for i in rest {
        if let Some(row) = rows
            .iter_mut()
            .find(|r| (y(i) - center(r)).abs() <= 0.75 * h)
        {
            row.push(i)
        } else {
            rows.push(vec![i])
        }
    }
    rows.sort_by(|a, b| center(a).total_cmp(&center(b)));
    for mut row in rows {
        row.sort_by(|&i, &j| key(i)[0].total_cmp(&key(j)[0]));
        out.extend(row)
    }
    out
}
/// 确认两个重叠片段同栏同向且不在图表内部，才允许交换顺序。
fn inverted(a: &Assembled, b: &Assembled, size: Size) -> bool {
    if a.flag("_visual_annotation_region_member")
        || b.flag("_visual_annotation_region_member")
        || a.value["_lane_is_span"] != b.value["_lane_is_span"]
        || a.direction() != b.direction()
    {
        return false;
    }
    let (Some([x, y]), Some([u, v])) = (a.declared(), b.declared()) else {
        return false;
    };
    let tol = 0.75
        * a.heights()
            .chain(b.heights())
            .reduce(f64::min)
            .unwrap_or(1.);
    if (x - u).abs() > tol || (y - v).abs() > tol {
        return false;
    }
    let p = geo::rotate(a.bbox(), size, a.direction());
    let q = geo::rotate(b.bbox(), size, b.direction());
    geo::center(p)[1] > geo::center(q)[1] + 0.1 * tol
        && geo::axis_overlap(p, q, 0, true) >= 0.35
        && p[3].min(q[3]) >= p[1].max(q[1])
}
/// 归正同栏倒序；独立居中的首标题应在其下紧邻的左栏节标题之前。
pub(super) fn stabilize(bs: &[Assembled], size: Size, ids: &mut Vec<usize>) {
    for _ in 0..ids.len() {
        let mut changed = false;
        for i in 1..ids.len() {
            if inverted(&bs[ids[i - 1]], &bs[ids[i]], size) {
                ids.swap(i - 1, i);
                changed = true
            }
        }
        if !changed {
            break;
        }
    }
    let [w, h] = size;
    let original = ids.clone();
    for &i in &original {
        let v = &bs[i];
        let a = v.bbox();
        if !matches!(v.kind(), "doc_title" | "paragraph_title")
            || v.angle() != 0
            || a[1] > 0.3 * h
            || width(a) > 0.65 * w
            || (geo::center(a)[0] - 0.5 * w).abs() > 0.08 * w
        {
            continue;
        }
        let height = depth(a);
        if original.iter().copied().any(|j| {
            let b = bs[j].bbox();
            i != j
                && (b[1] < a[1] - 0.25 * height
                    || b[3].min(a[3]) - b[1].max(a[1]) > 0.2 * depth(b).min(height))
        }) {
            continue;
        }
        let target = original
            .iter()
            .copied()
            .filter(|&j| {
                let b = bs[j].bbox();
                i != j
                    && matches!(bs[j].kind(), "paragraph_title" | "text")
                    && b[0] < 0.25 * w
                    && (0.0..=1.5 * height).contains(&(b[1] - a[3]))
            })
            .min_by(|&j, &k| bs[j].bbox()[1].total_cmp(&bs[k].bbox()[1]));
        if let Some(j) = target {
            let from = ids.iter().position(|&k| k == i).unwrap();
            let to = ids.iter().position(|&k| k == j).unwrap();
            if from > to {
                ids.remove(from);
                ids.insert(to, i)
            }
        }
    }
}
