//! 追踪两个扁平裁片之间连续的填色符号矩阵，防止只输出首尾两条。
use super::*;
type Color = [u32; 3];
type Mark = (f64, f64, f64, Color);
struct Matrix {
    diameter: f64,
    xs: Vec<f64>,
    rows: Vec<(f64, BTreeMap<usize, Color>)>,
}
/// 邻近标记吸附到同一轨道的最小坐标，防止间隔链不断扩大容差。
fn tracks(mut points: Vec<f64>, d: f64) -> Vec<f64> {
    points.sort_by(f64::total_cmp);
    let mut out = Vec::new();
    for p in points {
        if out.last().is_none_or(|&v| p - v > d) {
            out.push(p)
        }
    }
    out
}
/// 收集非白色、近方形的可见标记，按直径分组后建立局部行列投影。
fn matrices(paths: &Paths, size: Size) -> Vec<Matrix> {
    let max = 0.05 * size[0].min(size[1]);
    let mut marks = vec![];
    for p in paths {
        let Some([r, g, b, _]) = p.fill_rgba else {
            continue;
        };
        let w = width(p.bbox);
        if !p.fill_visible
            || r.min(g).min(b) >= 250
            || !(1.0..=max).contains(&w)
            || !(0.8 * w..=1.25 * w).contains(&depth(p.bbox))
        {
            continue;
        }
        let [x, y] = geo::center(p.bbox);
        marks.push((w, x, y, [r, g, b]))
    }
    marks.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut rest = marks.as_slice();
    let mut out = Vec::new();
    while let Some(first) = rest.first() {
        let n = rest.partition_point(|p| p.0 <= 1.25 * first.0);
        let group: &[Mark] = &rest[..n];
        rest = &rest[n..];
        if n < 16 {
            continue;
        }
        let diameter = median(group.iter().map(|p| p.0).collect());
        let xs = tracks(group.iter().map(|p| p.1).collect(), 0.2 * diameter);
        let ys = tracks(group.iter().map(|p| p.2).collect(), 0.2 * diameter);
        let mut rows = vec![BTreeMap::new(); ys.len()];
        for &(_, x, y, c) in group {
            let i = ys.partition_point(|&v| v <= y) - 1;
            let j = xs.partition_point(|&v| v <= x) - 1;
            rows[i].insert(j, c);
        }
        let rows = ys
            .into_iter()
            .zip(rows)
            .filter(|(_, r)| r.len() >= 4)
            .collect();
        out.push(Matrix { diameter, xs, rows });
    }
    out
}
impl Matrix {
    /// 要求跨越两条裁片边缘的至少四个公共列、两种颜色和两排完全缺失的符号。
    fn missing(&self, upper: Box4, lower: Box4, owners: &[Box4], w: f64) -> Option<String> {
        let xs = &self.xs;
        let left = upper[0].max(lower[0]);
        let right = upper[2].min(lower[2]);
        let local = self
            .rows
            .iter()
            .filter(|(y, row)| {
                (upper[1]..=lower[3]).contains(y)
                    && row
                        .keys()
                        .filter(|&&x| (left..=right).contains(&xs[x]))
                        .take(4)
                        .count()
                        == 4
            })
            .collect::<Vec<_>>();
        let i = local.iter().rposition(|a| a.0 <= upper[3])?;
        let j = local.iter().position(|a| a.0 >= lower[1])?;
        if j < i + 3 {
            return None;
        }
        let band = &local[i..=j];
        let steps = band.array_windows::<2>().map(|[a, b]| b.0 - a.0);
        let shortest = steps.clone().fold(f64::INFINITY, f64::min);
        if shortest < 0.8 * self.diameter
            || steps.fold(0., f64::max) > (4. * self.diameter).min(1.6 * shortest)
        {
            return None;
        }
        let shared = band[0]
            .1
            .keys()
            .copied()
            .filter(|&x| {
                (left..=right).contains(&xs[x]) && band.iter().all(|row| row.1.contains_key(&x))
            })
            .collect::<Vec<_>>();
        if shared.len() < 4 || xs[*shared.last()?] - xs[shared[0]] < 0.2 * w {
            return None;
        }
        let color = band[0].1[&shared[0]];
        if band.iter().all(|r| shared.iter().all(|x| r.1[x] == color)) {
            return None;
        }
        let missing = band[1..band.len() - 1]
            .iter()
            .filter(|row| {
                shared
                    .iter()
                    .filter(|&&x| !owners.iter().any(|&b| geo::contains(b, [xs[x], row.0])))
                    .take(4)
                    .count()
                    == 4
            })
            .take(2)
            .count();
        if missing < 2 {
            return None;
        }
        let b = [
            xs[shared[0]],
            band[0].0,
            xs[*shared.last()?],
            band.last()?.0,
        ];
        Some(format!(
            "{} 列填色符号在两个裁片间按行延续，至少两行各有四个符号未被承接，区域 {} pt",
            shared.len(),
            tenths(b)
        ))
    }
}
/// 仅当两个宽而扁的容器之间存在狭窄空带时才构造矩阵。
pub(super) fn detect(objects: &[Object], size: Size, paths: &Paths) -> Option<String> {
    if paths.len() < 16 {
        return None;
    }
    let [w, h] = size;
    let owners = objects
        .iter()
        .filter(|o| owner(o.k))
        .map(|o| absolute(o.b, size))
        .collect::<Vec<_>>();
    let mut strips = owners
        .iter()
        .copied()
        .filter(|&b| width(b) >= 0.25 * w && depth(b) <= 0.12 * h)
        .collect::<Vec<_>>();
    strips.sort_by(|a, b| a[1].total_cmp(&b[1]));
    let mut groups = None;
    for (i, &upper) in strips.iter().enumerate() {
        for &lower in strips[i + 1..]
            .iter()
            .take_while(|l| l[1] - upper[3] <= 0.12 * h)
        {
            if lower[1] <= upper[3] || geo::axis_overlap(upper, lower, 0, false) < 0.2 * w {
                continue;
            }
            let group = groups.get_or_insert_with(|| matrices(paths, size));
            if group.is_empty() {
                return None;
            }
            for g in group.iter() {
                if let Some(reason) = g.missing(upper, lower, &owners, w) {
                    return Some(reason);
                }
            }
        }
    }
    None
}
