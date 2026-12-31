//! 核对跨界长纵轨、行底纹和缺少表体容器的数值网格。
use super::*;
/// 带色行底纹在图外仍与多行独立文字对齐，说明图框可能只包含表格上半段。
fn striped(p: &Object, objects: &[Object], size: Size, paths: &Paths) -> Option<usize> {
    let b = absolute(p.b, size);
    let h = size[1];
    let mut groups = IndexMap::<_, Vec<Size>>::new();
    for path in paths {
        let Some(color) = path.fill_rgba else {
            continue;
        };
        let [x, y, r, t] = path.bbox;
        if !path.rectangle_bboxes.is_empty()
            && path.fill_visible
            && chroma(color) > 12
            && b[0] - 2. <= x
            && r <= b[2] + 2.
            && r - x > width(b) * 0.23
            && t - y >= 4.
        {
            groups
                .entry(([x, r].map(|v| (v / 2.).round_ties_even() as i64), color))
                .or_default()
                .push([y, t])
        }
    }
    for mut band in groups.into_values() {
        if !band.iter().any(|a| (b[1]..b[3]).contains(&a[0])) {
            continue;
        }
        band.retain(|a| (b[3] - 2.0..b[3] + 0.47 * h).contains(&a[0]));
        band.sort_by(|a, b| a.partial_cmp(b).unwrap());
        band.dedup();
        if band.len() < 3 || band[0][0] - b[3] > 0.12 * h {
            continue;
        }
        let mut ys = band
            .iter()
            .filter(|&&[y, t]| {
                objects.iter().any(|q| {
                    q.k == "text"
                        && (p.b[0]..p.b[2]).contains(&q.b[0])
                        && (y - 3.0..=t + 2.).contains(&(q.b[1] * h))
                })
            })
            .map(|v| v[0])
            .collect::<Vec<_>>();
        ys.dedup();
        if ys.len() >= 3 && ys[ys.len() - 1] - ys[0] > 0.08 * h {
            return Some(ys.len());
        }
    }
    None
}
/// 在横线下方找两组相邻的三列以上数值，各列位置必须相互匹配。
fn below(values: &[Size], b: Box4, h: f64) -> bool {
    let mut rows = BTreeMap::<i64, HashSet<i64>>::new();
    for &[x, y] in values {
        if (b[0]..=b[2]).contains(&x) && b[1] < y && y <= b[3] {
            rows.entry((y / 2.).round_ties_even() as i64)
                .or_default()
                .insert((x / 3.).round_ties_even() as i64);
        }
    }
    rows.retain(|_, v| v.len() >= 3);
    rows.iter().any(|(&y, cells)| {
        rows.range(y + 2..)
            .take_while(|&(&v, _)| (v - y) as f64 <= h * 0.04)
            .any(|(_, other)| {
                cells
                    .iter()
                    .filter(|&&x| [x - 1, x, x + 1].iter().any(|v| other.contains(v)))
                    .take(3)
                    .count()
                    >= 3
            })
    })
}
/// 比较已经输出的表图框、原生路径和没有被容器接收的短数值行。
pub(super) fn detect(
    bs: &[Block],
    objects: &[Object],
    size: Size,
    hor: &[Box4],
    ver: &[Box4],
    paths: &Paths,
) -> Option<String> {
    let [w, h] = size;
    let covers = objects
        .iter()
        .filter(|p| matches!(p.k, "table" | "image" | "chart"))
        .map(|p| p.b)
        .collect::<Vec<_>>();
    for p in objects.iter().filter(|p| matches!(p.k, "table" | "image")) {
        let b = absolute(p.b, size);
        if p.k == "table" && width(b) > w * 0.25 {
            let mut tracks = ver
                .iter()
                .filter(|q| {
                    (b[0] - 2.0..=b[2] + 2.).contains(&q[0])
                        && q[1] < b[3] - 6.
                        && q[3] > b[3] + 0.08 * h
                })
                .map(|q| q[0].round_ties_even())
                .collect::<Vec<_>>();
            tracks.sort_by(f64::total_cmp);
            tracks.dedup();
            if tracks.len() >= 3
                && tracks[tracks.len() - 1] - tracks[0] > 0.55 * width(b)
                && tables::continued(p.b, bs).is_some()
            {
                return Some(format!(
                    "至少三条纵轨跨过表底，表外仍有多行同列金额，原生表框 {}",
                    tuple(p.b)
                ));
            }
        }
        if p.k == "image"
            && fields(&p.t)
            && let Some(n) = striped(p, objects, size, paths)
        {
            return Some(format!(
                "表格图只覆盖前部，框外仍有 {n} 行同轨底纹及独立记录，区域 {}",
                tuple(p.b)
            ));
        }
    }
    let nums = objects
        .iter()
        .filter(|p| {
            p.k == "text"
                && p.t.chars().count() < 15
                && re!(r"^[+-]?\d[\d,.%]*$").is_match(p.t.trim_matches(ucd::is_space))
                && !covers.iter().any(|&q| geo::overlap(p.b, q, false) > 0.7)
        })
        .map(|p| [p.b[0] * w, (p.b[1] + p.b[3]) * h / 2.])
        .collect::<Vec<_>>();
    if nums.len() < 6 {
        return None;
    }
    for &[x, y, _, bottom] in ver {
        if bottom - y < h * 0.028 {
            continue;
        }
        for &[left, top, right, _] in hor {
            if left + 4. < x
                && x < right - 4.
                && y < top
                && top < bottom
                && right - left > w * 0.22
                && below(&nums, [left, top, right, bottom], h)
            {
                return Some(format!(
                    "横线分隔表头，纵轨两侧的表区没有容器，至少两行三列数值各自成块，区域 {} pt",
                    rounded([left, y, right, bottom])
                ));
            }
        }
    }
    if nums.len() < 9 {
        return None;
    }
    for &[x, y, _, bottom] in ver {
        if bottom - y < h * 0.12 {
            continue;
        }
        let mut left = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        let mut levels = HashSet::new();
        for &[a, t, r, _] in hor {
            if a + 2. < x && x < r - 2. && (y - 2.0..=bottom + 2.).contains(&t) && r - a > w * 0.22
            {
                levels.insert(t.round_ties_even() as i64);
                left = left.min(a);
                right = right.max(r);
            }
        }
        if levels.len() < 6 {
            continue;
        }
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        let mut n = 0;
        levels.clear();
        for &[a, t] in &nums {
            if (left..=right).contains(&a) && (y..=bottom).contains(&t) {
                n += 1;
                lo = lo.min(a);
                hi = hi.max(a);
                levels.insert((t / 3.).round_ties_even() as i64);
            }
        }
        if n >= 9 && levels.len() >= 5 && hi - lo > (right - left) * 0.3 {
            return Some(format!(
                "源页网格内多行数值落在独立文本中，区域 {} pt",
                rounded([left, y, right, bottom])
            ));
        }
    }
    None
}
