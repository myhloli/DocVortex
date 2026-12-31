//! 几何阅读顺序。分离跨栏元素后按投影空隙分区，最后按几何位置插回跨栏标题。
use crate::geometry::{area, bbox_center, normalize_bbox};
use docvortex_core::geometry::union_pair;
use docvortex_schema::BBox;
pub const DEFAULT_BETA: f64 = 1.3;
pub const MIN_GAP: f64 = 5.0;
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub beta: f64,
    pub density_threshold: f64,
    pub root_median_width: Option<f64>,
    pub min_vertical_gap: f64,
}
impl Default for Config {
    /// 共用文档阈值，演示文稿等调用方按坐标单位覆盖。
    fn default() -> Self {
        Self {
            beta: DEFAULT_BETA,
            density_threshold: 0.9,
            root_median_width: None,
            min_vertical_gap: MIN_GAP,
        }
    }
}
#[derive(Clone, Copy, Debug)]
struct Entry {
    index: usize,
    b: BBox,
}
impl Entry {
    /// 输入框已排除空区域，宽度恒正。
    fn width(self) -> f64 {
        self.b[2] - self.b[0]
    }
    /// 横向重合相对两者中较窄者计算。
    fn intersects(self, other: Self) -> bool {
        self.index != other.index
            && (self.b[2].min(other.b[2]) - self.b[0].max(other.b[0]))
                / self.width().min(other.width())
                >= 0.1
    }
}
/// 稳定兜底顺序先行后列，坐标相同按输入先后。
fn by_row(items: &mut [Entry]) {
    items.sort_by(|a, b| {
        a.b[1]
            .total_cmp(&b.b[1])
            .then(a.b[0].total_cmp(&b.b[0]))
            .then(a.index.cmp(&b.index))
    })
}
/// 跨栏判别只有根层允许调用方传入独立的宽度中位数。
fn separate(items: Vec<Entry>, beta: f64, root: Option<f64>) -> (Vec<Entry>, Vec<Entry>) {
    if items.len() < 3 {
        return (items, vec![]);
    }
    let median = root.filter(|v| *v > 0.).unwrap_or_else(|| {
        let mut widths: Vec<_> = items.iter().map(|e| e.width()).collect();
        widths.sort_by(f64::total_cmp);
        let n = widths.len();
        (widths[(n - 1) / 2] + widths[n / 2]) * 0.5
    });
    let (main, mut cross): (Vec<_>, Vec<_>) = items.iter().copied().partition(|e| {
        e.width() < median * beta
            || items
                .iter()
                .filter(|other| e.intersects(**other))
                .nth(1)
                .is_none()
    });
    by_row(&mut cross);
    (main, cross)
}
/// 在指定坐标轴上投影，取第一个并列的最大间隙。
fn gap(mut sorted: Vec<Entry>, axis: usize) -> (f64, f64) {
    sorted.sort_by(|a, b| {
        a.b[axis]
            .total_cmp(&b.b[axis])
            .then(a.b[axis + 2].total_cmp(&b.b[axis + 2]))
            .then(a.index.cmp(&b.index))
    });
    let mut edge = f64::INFINITY;
    let mut result = (0., 0.);
    for (i, e) in sorted.into_iter().enumerate() {
        if e.b[axis] - edge > result.0 {
            result = (e.b[axis] - edge, (e.b[axis] + edge) * 0.5)
        }
        if i == 0 || e.b[axis + 2] > edge {
            edge = e.b[axis + 2]
        }
    }
    result
}
/// 密集区域先按行，普通分栏先按列。窄碎片只影响间隙选择，仍参与分组。
fn cut(items: &[Entry], cfg: Config) -> Option<(usize, f64)> {
    if items.len() < 2 {
        return None;
    }
    let region = items.iter().map(|e| e.b).reduce(union_pair)?;
    let density = (items.iter().map(|e| area(e.b)).sum::<f64>() / area(region)).min(1.);
    let axes = if density > cfg.density_threshold {
        [1, 0]
    } else {
        [0, 1]
    };
    for axis in axes {
        let limit = if axis == 0 {
            cfg.min_vertical_gap
        } else {
            MIN_GAP
        };
        let mut best = gap(items.to_vec(), axis);
        if axis == 0 && best.0 < limit && items.len() >= 3 {
            let min_width = (region[2] - region[0]) * 0.1;
            let keep: Vec<_> = items
                .iter()
                .copied()
                .filter(|e| e.width() >= min_width)
                .collect();
            if keep.len() >= 2 && keep.len() != items.len() {
                let filtered = gap(keep, 0);
                if filtered.0 > best.0 && filtered.0 >= limit {
                    best = filtered
                }
            }
        }
        if best.0 >= limit {
            return Some((axis, best.1));
        }
    }
    None
}
/// 以显式栈处理任意嵌套分区。没有合法坐标的项目原序追加，绝不丢弃。
pub fn order(boxes: &[Option<BBox>], config: Config) -> Vec<usize> {
    enum Job {
        Region(Vec<Entry>, Option<f64>),
        Merge(usize, Vec<Entry>),
    }
    let mut tail = vec![];
    let mut items = vec![];
    for (index, &raw) in boxes.iter().enumerate() {
        if let Some(b) = normalize_bbox(raw) {
            items.push(Entry { index, b })
        } else {
            tail.push(index)
        }
    }
    let mut work = vec![Job::Region(items, config.root_median_width)];
    let mut ordered: Vec<Entry> = Vec::with_capacity(boxes.len());
    while let Some(job) = work.pop() {
        match job {
            Job::Merge(start, cross) => {
                let mut main = ordered.split_off(start);
                for entry in cross {
                    main.retain(|e| {
                        if e.b[3] <= entry.b[1] {
                            ordered.push(*e);
                            false
                        } else {
                            true
                        }
                    });
                    ordered.push(entry)
                }
                ordered.extend(main)
            }
            Job::Region(items, root) => {
                let (mut main, cross) = separate(items, config.beta, root);
                if !cross.is_empty() {
                    work.push(Job::Merge(ordered.len(), cross))
                }
                if let Some((axis, pos)) = cut(&main, config) {
                    let (first, second): (Vec<_>, Vec<_>) = main
                        .iter()
                        .copied()
                        .partition(|v| bbox_center(v.b)[axis] < pos);
                    if !first.is_empty() && !second.is_empty() {
                        work.push(Job::Region(second, None));
                        work.push(Job::Region(first, None));
                        continue;
                    }
                }
                by_row(&mut main);
                ordered.extend(main)
            }
        }
    }
    ordered.into_iter().map(|e| e.index).chain(tail).collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    /// 跨栏标题前置，窄栏从上往下，缺少位置的条目最后输出。
    #[test]
    fn cross_and_tail() {
        let b = [
            None,
            Some([100., 30., 130., 44.]),
            Some([0., 58., 30., 65.]),
            Some([0., 0., 130., 14.]),
            Some([0., 31., 30., 39.]),
            Some([0., 0., 0., 2.]),
        ];
        assert_eq!(order(&b, Config::default()), vec![3, 4, 2, 1, 0, 5])
    }
}
