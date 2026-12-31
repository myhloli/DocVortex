//! 长图分页专用的行扫描与游程组件统计，不分配全幅像素标签。

use std::collections::{BTreeMap, BTreeSet};

mod headings;
mod pictures;
mod planning;
mod tables;
pub use planning::{
    PartitionPlan, analysis_image, plan_rgb, plan_rgb_protected, plan_rgb_with_guards,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Component {
    pub x0: usize,
    pub y0: usize,
    pub x1: usize,
    pub y1: usize,
    pub pixels: usize,
}

impl Component {
    /// 合并八连通成员的半开几何与实际前景像素数量。
    fn merge(&mut self, other: &Self) {
        self.x0 = self.x0.min(other.x0);
        self.y0 = self.y0.min(other.y0);
        self.x1 = self.x1.max(other.x1);
        self.y1 = self.y1.max(other.y1);
        self.pixels += other.pixels;
    }
}

#[derive(Clone, Debug)]
struct Run {
    start: usize,
    end: usize,
    component: usize,
}

pub struct RunComponents {
    width: usize,
    row: usize,
    runs_seen: usize,
    max_runs: usize,
    max_components: usize,
    previous: Vec<Run>,
    active: Vec<Component>,
    finished: Vec<Component>,
}

/// 查找并压缩本次相邻行合并的组件根，索引不扩展到全幅像素。
fn root(parents: &mut [usize], index: usize) -> usize {
    let mut current = index;
    while parents[current] != current {
        let parent = parents[current];
        parents[current] = parents[parent];
        current = parents[current];
    }
    current
}

impl RunComponents {
    /// 初始化有明确游程和组件上限的逐行统计器。
    pub fn new(width: usize, max_runs: usize, max_components: usize) -> Result<Self, String> {
        if width == 0 || max_runs == 0 || max_components == 0 {
            return Err("invalid component scan budget".into());
        }
        Ok(Self {
            width,
            row: 0,
            runs_seen: 0,
            max_runs,
            max_components,
            previous: Vec::new(),
            active: Vec::new(),
            finished: Vec::new(),
        })
    }

    /// 扫描一行非零前景，保留跨条带活跃组件并及时结束离开当前行的成员。
    pub fn push(&mut self, mask: &[u8]) -> Result<(), String> {
        if mask.len() != self.width {
            return Err("component row width mismatch".into());
        }
        let next_row = self.row.checked_add(1).ok_or("component height overflow")?;
        next_row
            .checked_mul(self.width)
            .ok_or("component pixel count overflow")?;
        let mut runs = Vec::new();
        let mut x = 0;
        while x < self.width {
            if mask[x] == 0 {
                x += 1;
                continue;
            }
            let start = x;
            while x < self.width && mask[x] != 0 {
                x += 1;
            }
            self.runs_seen = self.runs_seen.checked_add(1).ok_or("run count overflow")?;
            if self.runs_seen > self.max_runs {
                return Err("resource_limit: component run budget exceeded".into());
            }
            runs.push(Run {
                start,
                end: x,
                component: self.active.len() + runs.len(),
            });
        }
        let mut members = std::mem::take(&mut self.active);
        for run in &runs {
            members.push(Component {
                x0: run.start,
                y0: self.row,
                x1: run.end,
                y1: next_row,
                pixels: run.end - run.start,
            });
        }
        let mut parents: Vec<usize> = (0..members.len()).collect();
        let mut first = 0;
        for run in &runs {
            // 半开区间端点相等时，两个像素在相邻行仍构成对角八连通。
            while first < self.previous.len() && self.previous[first].end < run.start {
                first += 1;
            }
            for previous in &self.previous[first..] {
                if previous.start > run.end {
                    break;
                }
                let a = root(&mut parents, previous.component);
                let b = root(&mut parents, run.component);
                parents[b.max(a)] = a.min(b);
            }
        }
        let mut merged: BTreeMap<usize, Component> = BTreeMap::new();
        for (index, component) in members.into_iter().enumerate() {
            let key = root(&mut parents, index);
            if let Some(existing) = merged.get_mut(&key) {
                existing.merge(&component);
            } else {
                merged.insert(key, component);
            }
        }
        let active_roots: BTreeSet<usize> = runs
            .iter()
            .map(|run| root(&mut parents, run.component))
            .collect();
        let mut indices = BTreeMap::new();
        for (key, component) in merged {
            if active_roots.contains(&key) {
                indices.insert(key, self.active.len());
                self.active.push(component);
            } else {
                self.finished.push(component);
            }
        }
        if self.finished.len() + self.active.len() > self.max_components {
            return Err("resource_limit: component count budget exceeded".into());
        }
        for run in &mut runs {
            run.component = indices[&root(&mut parents, run.component)];
        }
        self.previous = runs;
        self.row = next_row;
        Ok(())
    }

    /// 结束末行活跃组件并按几何排序，返回统计而不是全幅标签数组。
    pub fn finish(mut self) -> Vec<Component> {
        self.finished.append(&mut self.active);
        self.finished
            .sort_by_key(|item| (item.y0, item.x0, item.y1, item.x1));
        self.finished
    }
}

/// 使用现有整数灰度权重读取 RGB 像素，不创建整幅灰度副本。
fn gray(rgb: &[u8], pixel: usize) -> u64 {
    let offset = pixel * 3;
    (rgb[offset] as u64 * 9798
        + rgb[offset + 1] as u64 * 19235
        + rgb[offset + 2] as u64 * 3735
        + 16384)
        >> 15
}

struct LocalColumns {
    sums: Vec<u64>,
    squares: Vec<u64>,
    counts: Vec<[u32; 16]>,
    bin_sums: Vec<[u32; 16]>,
}

impl LocalColumns {
    /// 用固定16档直方图估计局部主背景，工作集只随图宽增加。
    fn new(width: usize) -> Self {
        Self {
            sums: vec![0; width],
            squares: vec![0; width],
            counts: vec![[0; 16]; width],
            bin_sums: vec![[0; 16]; width],
        }
    }
}

/// 更新逐列统计和灰度直方图，避免密集文字将窗口均值误当成背景颜色。
fn update_row(rgb: &[u8], width: usize, y: usize, columns: &mut LocalColumns, add: bool) {
    for x in 0..width {
        let value = gray(rgb, y * width + x);
        let bin = value as usize / 16;
        if add {
            columns.sums[x] += value;
            columns.squares[x] += value * value;
            columns.counts[x][bin] += 1;
            columns.bin_sums[x][bin] += value as u32;
        } else {
            columns.sums[x] -= value;
            columns.squares[x] -= value * value;
            columns.counts[x][bin] -= 1;
            columns.bin_sums[x][bin] -= value as u32;
        }
    }
}

/// 以 O(width) 工作集计算双极性局部前景，回调逐行消费临时 mask。
pub fn visit_foreground_rows<F>(
    rgb: &[u8],
    width: usize,
    height: usize,
    radius: usize,
    min_delta: u8,
    mut consume: F,
) -> Result<(), String>
where
    F: FnMut(usize, &[u8]) -> Result<(), String>,
{
    let size = width
        .checked_mul(height)
        .and_then(|v| v.checked_mul(3))
        .ok_or("image dimensions overflow")?;
    if width == 0
        || height == 0
        || rgb.len() != size
        || radius == 0
        || radius > 64
        || min_delta == 0
    {
        return Err("invalid foreground input or local window".into());
    }
    let mut columns = LocalColumns::new(width);
    let mut mask = vec![0u8; width];
    for y in 0..(radius + 1).min(height) {
        update_row(rgb, width, y, &mut columns, true);
    }
    for y in 0..height {
        if y > 0 {
            if y > radius {
                update_row(rgb, width, y - radius - 1, &mut columns, false);
            }
            if y + radius < height {
                update_row(rgb, width, y + radius, &mut columns, true);
            }
        }
        let rows = ((y + radius + 1).min(height) - y.saturating_sub(radius)) as u64;
        let mut sum: u64 = columns.sums[..(radius + 1).min(width)].iter().sum();
        let mut squared: u64 = columns.squares[..(radius + 1).min(width)].iter().sum();
        let mut counts = [0u64; 16];
        let mut bin_sums = [0u64; 16];
        for x in 0..(radius + 1).min(width) {
            for bin in 0..16 {
                counts[bin] += columns.counts[x][bin] as u64;
                bin_sums[bin] += columns.bin_sums[x][bin] as u64;
            }
        }
        for (x, output) in mask.iter_mut().enumerate() {
            if x > 0 {
                if x > radius {
                    let remove = x - radius - 1;
                    sum -= columns.sums[remove];
                    squared -= columns.squares[remove];
                    for bin in 0..16 {
                        counts[bin] -= columns.counts[remove][bin] as u64;
                        bin_sums[bin] -= columns.bin_sums[remove][bin] as u64;
                    }
                }
                if x + radius < width {
                    let add = x + radius;
                    sum += columns.sums[add];
                    squared += columns.squares[add];
                    for bin in 0..16 {
                        counts[bin] += columns.counts[add][bin] as u64;
                        bin_sums[bin] += columns.bin_sums[add][bin] as u64;
                    }
                }
            }
            let column_count = ((x + radius + 1).min(width) - x.saturating_sub(radius)) as u64;
            let count = rows * column_count;
            let background = (0..16).max_by_key(|&bin| (counts[bin], bin)).unwrap();
            let background_count = counts[background];
            let difference =
                (gray(rgb, y * width + x) * background_count).abs_diff(bin_sums[background]);
            let variance_numerator = squared * count - sum * sum;
            // 同时检查明暗两种极性；整数方差比较避免平台浮点边界漂移。
            *output = u8::from(
                difference >= min_delta as u64 * background_count
                    && difference as u128 * difference as u128 * 16 * count as u128 * count as u128
                        >= variance_numerator as u128
                            * background_count as u128
                            * background_count as u128,
            );
        }
        consume(y, &mask)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 独立逐像素搜索八连通成员，作为游程扫描的小图参考。
    fn flood_fill(mask: &[u8], width: usize, height: usize) -> Vec<Component> {
        let mut seen = vec![false; mask.len()];
        let mut result = Vec::new();
        for origin in 0..mask.len() {
            if seen[origin] || mask[origin] == 0 {
                continue;
            }
            seen[origin] = true;
            let mut stack = vec![origin];
            let mut item = Component {
                x0: origin % width,
                x1: origin % width + 1,
                y0: origin / width,
                y1: origin / width + 1,
                pixels: 0,
            };
            while let Some(index) = stack.pop() {
                let (x, y) = (index % width, index / width);
                item.merge(&Component {
                    x0: x,
                    x1: x + 1,
                    y0: y,
                    y1: y + 1,
                    pixels: 1,
                });
                for ny in y.saturating_sub(1)..=(y + 1).min(height - 1) {
                    for nx in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                        let target = ny * width + nx;
                        if !seen[target] && mask[target] != 0 {
                            seen[target] = true;
                            stack.push(target);
                        }
                    }
                }
            }
            result.push(item);
        }
        result.sort_by_key(|item| (item.y0, item.x0, item.y1, item.x1));
        result
    }

    #[test]
    /// 穷举三乘四二值图，覆盖对角相邻、分裂后重连和末行结束。
    fn runs_match_independent_flood_fill() {
        for bits in 0u32..4096 {
            let mask: Vec<u8> = (0..12).map(|i| ((bits >> i) & 1) as u8).collect();
            let mut scan = RunComponents::new(3, 100, 100).unwrap();
            for row in mask.chunks(3) {
                scan.push(row).unwrap();
            }
            assert_eq!(scan.finish(), flood_fill(&mask, 3, 4), "bits={bits}");
        }
    }

    #[test]
    /// 朴素窗口独立累加，核对流式局部统计在图像边缘的分母和极性。
    fn foreground_matches_naive_local_windows() {
        let (width, height) = (13, 9);
        let rgb: Vec<u8> = (0..width * height * 3)
            .map(|i| ((i * 37 + i / 5) % 256) as u8)
            .collect();
        for radius in [1, 2, 4, 8] {
            let mut actual = Vec::new();
            visit_foreground_rows(&rgb, width, height, radius, 7, |_, row| {
                actual.extend_from_slice(row);
                Ok(())
            })
            .unwrap();
            let mut expected = Vec::new();
            for y in 0usize..height {
                for x in 0usize..width {
                    let mut values = Vec::new();
                    for yy in y.saturating_sub(radius)..(y + radius + 1).min(height) {
                        for xx in x.saturating_sub(radius)..(x + radius + 1).min(width) {
                            values.push(gray(&rgb, yy * width + xx));
                        }
                    }
                    let count = values.len() as u64;
                    let sum: u64 = values.iter().sum();
                    let sq: u64 = values.iter().map(|v| v * v).sum();
                    let mut bins = [
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                    ];
                    for &value in &values {
                        bins[value as usize / 16].push(value);
                    }
                    let background = bins
                        .iter()
                        .enumerate()
                        .max_by_key(|(bin, items)| (items.len(), *bin))
                        .unwrap()
                        .1;
                    let background_count = background.len() as u64;
                    let background_sum: u64 = background.iter().sum();
                    let diff =
                        (gray(&rgb, y * width + x) * background_count).abs_diff(background_sum);
                    expected.push(u8::from(
                        diff >= 7 * background_count
                            && diff as u128 * diff as u128 * 16 * count as u128 * count as u128
                                >= (sq * count - sum * sum) as u128
                                    * background_count as u128
                                    * background_count as u128,
                    ));
                }
            }
            assert_eq!(actual, expected);
        }
    }

    #[test]
    /// 病理噪声达到预算后明确失败，不丢弃剩余组件以伪造安全空隙。
    fn budgets_fail_explicitly() {
        let mut scan = RunComponents::new(5, 2, 10).unwrap();
        assert!(
            scan.push(&[1, 0, 1, 0, 1])
                .unwrap_err()
                .contains("resource_limit")
        );
        assert!(visit_foreground_rows(&[], usize::MAX, 2, 2, 7, |_, _| Ok(())).is_err());
    }

    #[test]
    /// 稀疏笔画不能把纯色背景连成整段，覆盖反色和暗底深字而非只按亮度判极性。
    fn dominant_background_does_not_become_foreground() {
        for (background, ink) in [(255u8, 0u8), (0, 255), (255, 235), (40, 20)] {
            let mut rgb = vec![background; 70 * 50 * 3];
            let mut expected = vec![0u8; 70 * 50];
            for y in 20..27 {
                for x in 30..34 {
                    rgb[(y * 70 + x) * 3..(y * 70 + x) * 3 + 3].fill(ink);
                    expected[y * 70 + x] = 1;
                }
            }
            let mut actual = Vec::new();
            visit_foreground_rows(&rgb, 70, 50, 8, 8, |_, row| {
                actual.extend_from_slice(row);
                Ok(())
            })
            .unwrap();
            assert_eq!(actual, expected, "background={background}, ink={ink}");
        }
    }
}
