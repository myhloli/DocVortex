//! 为可解释的直线网格补充整行切点；不删除边框，不推断没有横线的合并单元格。

use super::{Component, visit_foreground_rows};
use std::collections::BTreeMap;

mod gray;
mod rules;
pub(super) use rules::tall_table_row_boundaries;

struct Grid {
    columns: Vec<[usize; 2]>,
    rows: Vec<[usize; 2]>,
}

/// 扣除明确的扫描/比较预算，不能把未完成的分析当作没有安全边界。
fn charge(remaining: &mut usize, amount: usize) -> Result<(), String> {
    *remaining = remaining
        .checked_sub(amount)
        .ok_or("resource_limit: table evidence budget exceeded")?;
    Ok(())
}

/// 仅接受贯穿组件高度的细竖线；缺损和横向合并造成的断线留给后续独立策略。
fn verticals(mask: &[u8], width: usize, region: &Component, thickness: usize) -> Vec<[usize; 2]> {
    let mut result = Vec::new();
    let mut start = None;
    for x in region.x0..=region.x1 {
        let full = x < region.x1 && (region.y0..region.y1).all(|y| mask[y * width + x] & 1 != 0);
        if full {
            start.get_or_insert(x);
        } else if let Some(a) = start.take()
            && x - a <= thickness
        {
            result.push([a, x]);
        }
    }
    result
}

/// 将锚定在贯通竖线上的水平游程合并为细横线；部分横线只解释网格，不成为切点。
fn horizontals(
    mask: &[u8],
    width: usize,
    region: &Component,
    columns: &[[usize; 2]],
    thickness: usize,
) -> Result<Vec<[usize; 4]>, String> {
    let mut anchors = vec![false; width];
    for &[a, b] in columns {
        anchors[a..b].fill(true);
    }
    let mut lines: Vec<[usize; 4]> = Vec::new();
    let mut latest = BTreeMap::new();
    let minimum = ((region.x1 - region.x0) / 8).max(8);
    for y in region.y0..region.y1 {
        let mut x = region.x0;
        while x < region.x1 {
            if mask[y * width + x] & 1 == 0 {
                x += 1;
                continue;
            }
            let a = x;
            while x < region.x1 && mask[y * width + x] & 1 != 0 {
                x += 1;
            }
            if x - a < minimum || !anchors[a] || !anchors[x - 1] {
                continue;
            }
            let key = (a, x);
            if let Some(&index) = latest.get(&key) {
                let line: &mut [usize; 4] = &mut lines[index];
                if line[3] == y {
                    line[3] = y + 1;
                    continue;
                }
            }
            if lines.len() >= 250_000 {
                return Err("resource_limit: table line budget exceeded".into());
            }
            latest.insert(key, lines.len());
            lines.push([a, y, x, y + 1]);
        }
    }
    lines.retain(|line| line[3] - line[1] <= thickness);
    Ok(lines)
}

/// 把可解释的直线范围转成闭合网格几何；部分横线仍不提供跨合并单元格的切点。
#[allow(clippy::type_complexity)]
fn geometry(
    mask: &[u8],
    width: usize,
    region: &Component,
    thickness: usize,
) -> Result<Option<(Grid, Vec<[usize; 4]>)>, String> {
    let columns = verticals(mask, width, region, thickness);
    if columns.len() < 3 || columns[0][0] != region.x0 || columns.last().unwrap()[1] != region.x1 {
        return Ok(None);
    }
    let horizontal = horizontals(mask, width, region, &columns, thickness)?;
    let rows: Vec<_> = horizontal
        .iter()
        .filter(|line| line[0] == region.x0 && line[2] == region.x1)
        .map(|line| [line[1], line[3]])
        .collect();
    if rows.len() < 4 || rows[0][0] != region.y0 || rows.last().unwrap()[1] != region.y1 {
        return Ok(None);
    }
    Ok(Some((Grid { columns, rows }, horizontal)))
}

/// 在二值分析掩码的第二位暂记规则线并集，只计一次交点，随后还原该区域。
fn explains_component(
    mask: &mut [u8],
    width: usize,
    region: &Component,
    columns: &[[usize; 2]],
    horizontals: &[[usize; 4]],
) -> bool {
    let mut count = 0;
    for [x0, y0, x1, y1] in columns
        .iter()
        .map(|&[a, b]| [a, region.y0, b, region.y1])
        .chain(horizontals.iter().copied())
    {
        for y in y0..y1 {
            for value in &mut mask[y * width + x0..y * width + x1] {
                if *value & 2 == 0 {
                    count += 1;
                    *value |= 2;
                }
            }
        }
    }
    for y in region.y0..region.y1 {
        for value in &mut mask[y * width + region.x0..y * width + region.x1] {
            *value &= 1;
        }
    }
    count == region.pixels
}

/// 要求多个完整行组中至少两列有非实心字形，拒绝空网格、大图形及跨线内容。
fn text_cells(components: &[&Component], region: &Component, grid: &Grid, width: usize) -> bool {
    let mut cells = BTreeMap::<(usize, usize), usize>::new();
    for &item in components {
        if std::ptr::eq(item, region)
            || item.x1 <= region.x0
            || item.x0 >= region.x1
            || item.y1 <= region.y0
            || item.y0 >= region.y1
        {
            continue;
        }
        let column = grid.columns.partition_point(|span| span[1] <= item.x0);
        let row = grid.rows.partition_point(|span| span[1] <= item.y0);
        let w = item.x1 - item.x0;
        let h = item.y1 - item.y0;
        if column == 0
            || column >= grid.columns.len()
            || row == 0
            || row >= grid.rows.len()
            || item.x1 > grid.columns[column][0]
            || item.y1 > grid.rows[row][0]
            || w > width / 8
            || h > width / 12
        {
            return false;
        }
        if w >= 2 && h >= 3 && item.pixels >= 3 && item.pixels * 10 < w * h * 9 {
            *cells.entry((row, column)).or_default() += 1;
        }
    }
    let mut populated = BTreeMap::<usize, usize>::new();
    for ((row, _), count) in cells {
        if count >= 2 {
            *populated.entry(row).or_default() += 1;
        }
    }
    populated.values().filter(|&&columns| columns >= 2).count() >= 3
}

/// 原图颜色比较保留细微抗锯齿容差，不把黑白两侧或彩色笔画视为相同颜色。
fn near(a: &[u8], b: &[u8]) -> bool {
    (0..3).all(|channel| a[channel].abs_diff(b[channel]) <= 12)
}

/// 返回指定像素的三通道视图，所有调用坐标均由已验证的图像范围约束。
fn pixel(rgb: &[u8], width: usize, x: usize, y: usize) -> &[u8] {
    let offset = (y * width + x) * 3;
    &rgb[offset..offset + 3]
}

/// 核验行内给定区间为同色净空或同色规则线，任意有对比的文字边缘都会拒绝。
fn uniform(rgb: &[u8], width: usize, y: usize, a: usize, b: usize, color: &[u8]) -> bool {
    (a..b).all(|x| near(pixel(rgb, width, x, y), color))
}

/// 表格切缝的背景净空要求逐像素一致，不能沿用规则线抗锯齿容差吞掉近白细笔画。
fn blank(rgb: &[u8], width: usize, y: usize, a: usize, b: usize, color: &[u8]) -> bool {
    (a..b).all(|x| pixel(rgb, width, x, y) == color)
}

/// 只认证表外在整个表高内逐像素不变的竖向背景边界，不用局部同色条带豁免文字。
fn stable_outer_edges(
    rgb: &[u8],
    width: usize,
    height: usize,
    region: &Component,
    divisor: usize,
) -> Vec<bool> {
    let y0 = (region.y0 * divisor).min(height - 1);
    let y1 = (region.y1 * divisor).min(height);
    let left = (region.x0 * divisor + divisor + 1).min(width);
    let right = (region.x1 * divisor).saturating_sub(divisor + 1).min(width);
    let mut columns = vec![false; width];
    for x in (0..left).chain(right..width) {
        let color = pixel(rgb, width, x, y0);
        columns[x] = (y0..y1).all(|y| pixel(rgb, width, x, y) == color);
    }
    (0..width)
        .map(|x| x > 0 && columns[x - 1] && columns[x])
        .collect()
}

/// 表外横向变化只有经过全表高认证的背景边缘可通过，局部细字仍按原图精确比较。
fn outer_blank(rgb: &[u8], width: usize, y: usize, a: usize, b: usize, stable: &[bool]) -> bool {
    (a.saturating_add(1)..b)
        .all(|x| pixel(rgb, width, x, y) == pixel(rgb, width, x - 1, y) || stable[x])
}

/// 在原分辨率定位完整横线及两侧竖线，逐像素检查上下净空，切点只取横线顶边。
#[allow(clippy::too_many_arguments)]
fn original_boundary(
    rgb: &[u8],
    width: usize,
    height: usize,
    region: &Component,
    grid: &Grid,
    band: [usize; 2],
    divisor: usize,
    outer_edges: &[bool],
) -> Option<[usize; 2]> {
    let guard = (width / 500).clamp(2, 6);
    let projected_left = region.x0 * divisor;
    let projected_right = (region.x1 * divisor).min(width);
    let inner_left = projected_left + divisor * 2;
    let inner_right = projected_right.saturating_sub(divisor * 2);
    if inner_left >= inner_right {
        return None;
    }
    let start = (band[0] * divisor).saturating_sub(divisor + 1);
    let limit = (band[1] * divisor + divisor + 1).min(height);
    for first in start..limit {
        let color = pixel(rgb, width, inner_left, first);
        if !uniform(rgb, width, first, inner_left, inner_right, color) {
            continue;
        }
        let mut end = first + 1;
        while end < limit && uniform(rgb, width, end, inner_left, inner_right, color) {
            end += 1;
        }
        if first < guard || end + guard >= height || end == limit {
            return None;
        }
        let mut left = inner_left;
        while left > 0 && near(pixel(rgb, width, left - 1, first), color) {
            left -= 1;
        }
        let mut right = inner_right;
        while right < width && near(pixel(rgb, width, right, first), color) {
            right += 1;
        }
        if left.abs_diff(projected_left) > divisor + 1
            || right.abs_diff(projected_right) > divisor + 1
        {
            return None;
        }
        let upper = first - guard;
        let lower = end + guard;
        let mut columns = Vec::new();
        for &[a, b] in &grid.columns {
            let search_left = (a * divisor).saturating_sub(divisor + 1);
            let search_right = (b * divisor + divisor + 1).min(width);
            let point =
                (search_left..search_right).find(|&x| near(pixel(rgb, width, x, upper), color))?;
            let mut x0 = point;
            while x0 > 0 && near(pixel(rgb, width, x0 - 1, upper), color) {
                x0 -= 1;
            }
            let mut x1 = point + 1;
            while x1 < width && near(pixel(rgb, width, x1, upper), color) {
                x1 += 1;
            }
            if x0.abs_diff(a * divisor) > divisor + 1
                || x1.abs_diff((b * divisor).min(width)) > divisor + 1
                || !(upper..lower).all(|y| uniform(rgb, width, y, x0, x1, color))
            {
                return None;
            }
            columns.push([x0, x1]);
        }
        if columns.first()?[0] != left || columns.last()?[1] != right {
            return None;
        }
        for y in upper..lower {
            for [a, b] in [[0, left], [right, width]] {
                if a < b && !outer_blank(rgb, width, y, a, b, outer_edges) {
                    return None;
                }
            }
            if (first..end).contains(&y) {
                if !uniform(rgb, width, y, left, right, color) {
                    return None;
                }
            } else {
                for pair in columns.windows(2) {
                    let (a, b) = (pair[0][1], pair[1][0]);
                    if a >= b {
                        return None;
                    }
                    let background = pixel(rgb, width, a, y);
                    if near(background, color) || !blank(rgb, width, y, a, b, background) {
                        return None;
                    }
                }
            }
        }
        return Some([first, end]);
    }
    None
}

/// 仅为超高规则表格补充原图整数边界，分析掩码与所有循环都有输入相关的上限。
#[allow(clippy::too_many_arguments)]
pub(super) fn table_boundaries(
    analysis: &[u8],
    aw: usize,
    ah: usize,
    components: &[&Component],
    pictures: &[Component],
    rgb: &[u8],
    width: usize,
    height: usize,
    divisor: usize,
    target: usize,
    max_analysis_pixels: usize,
) -> Result<Vec<[usize; 2]>, String> {
    let regions: Vec<_> = components
        .iter()
        .copied()
        .filter(|item| {
            item.x1 - item.x0 >= aw / 2 && (item.y1 - item.y0) * divisor > target * 3 / 2
        })
        .collect();
    if regions.is_empty() {
        return Ok(Vec::new());
    }
    let mut mask = vec![0u8; aw * ah];
    visit_foreground_rows(analysis, aw, ah, (aw / 32).clamp(4, 24), 8, |y, row| {
        mask[y * aw..(y + 1) * aw].copy_from_slice(row);
        Ok(())
    })?;
    let mut remaining = max_analysis_pixels.saturating_mul(16);
    let mut original_remaining = width.saturating_mul(height).saturating_mul(4);
    let thickness = (aw / 100).clamp(2, 6);
    let mut boundaries = Vec::new();
    for region in regions {
        charge(&mut remaining, pictures.len() + components.len())?;
        if pictures.iter().any(|picture| {
            picture.x0 < region.x1
                && picture.x1 > region.x0
                && picture.y0 < region.y1
                && picture.y1 > region.y0
        }) {
            continue;
        }
        charge(
            &mut remaining,
            (region.x1 - region.x0) * (region.y1 - region.y0) * 4,
        )?;
        let exact = geometry(&mask, aw, region, thickness)?.and_then(|(grid, horizontal)| {
            (explains_component(&mut mask, aw, region, &grid.columns, &horizontal)
                && text_cells(components, region, &grid, aw))
            .then_some((region.clone(), grid))
        });
        let resolved = match exact {
            Some(value) => Some(value),
            None => gray::refined_grid(
                analysis,
                &mut mask,
                aw,
                region,
                (target * 3 / 2).div_ceil(divisor),
                thickness,
                max_analysis_pixels,
                &mut remaining,
            )?,
        };
        let Some((region, grid)) = resolved else {
            continue;
        };
        charge(
            &mut original_remaining,
            (region.y1 - region.y0) * divisor * width,
        )?;
        let outer_edges = stable_outer_edges(rgb, width, height, &region, divisor);
        for &band in &grid.rows[1..grid.rows.len() - 1] {
            charge(
                &mut original_remaining,
                ((band[1] - band[0] + 1) * divisor * 2 + 20) * width * 2,
            )?;
            if let Some(boundary) = original_boundary(
                rgb,
                width,
                height,
                &region,
                &grid,
                band,
                divisor,
                &outer_edges,
            ) {
                boundaries.push(boundary);
            }
        }
    }
    boundaries.sort_unstable();
    boundaries.dedup();
    Ok(boundaries)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 在白色RGB画布上绘制半开黑矩形，测试只提供源图几何，不调用被测网格提取器。
    fn black(rgb: &mut [u8], width: usize, rect: [usize; 4]) {
        for y in rect[1]..rect[3] {
            rgb[(y * width + rect[0]) * 3..(y * width + rect[2]) * 3].fill(0);
        }
    }

    /// 构造含字形的规则表、跨三行合并表或空网格，奇数坐标用于检查原图边界精化。
    fn fixture(merged: bool, text: bool) -> (Vec<u8>, usize, usize) {
        let (width, height) = (801, 3000);
        let mut rgb = vec![255; width * height * 3];
        for x in [41, 221, 501, 761] {
            black(&mut rgb, width, [x, 101, x + 1, 2902]);
        }
        for (index, y) in (101..=2901).step_by(100).enumerate() {
            let left = if merged && index % 3 != 0 && y != 2901 {
                221
            } else {
                41
            };
            black(&mut rgb, width, [left, y, 762, y + 1]);
            if text && y < 2901 {
                for start_x in [70, 270] {
                    if merged && start_x == 70 && index % 3 != 0 {
                        continue;
                    }
                    for offset in [0, 25, 50] {
                        let x = start_x + offset;
                        // 非实心的E字形有真实横竖笔画，且始终离开表格边框。
                        black(&mut rgb, width, [x, y + 30, x + 3, y + 48]);
                        for dy in [30, 38, 45] {
                            black(&mut rgb, width, [x, y + dy, x + 14, y + dy + 3]);
                        }
                    }
                }
            }
        }
        (rgb, width, height)
    }

    /// 使用完整生产入口，取得实际采用的表格边界而非孤立分类结果。
    fn plan(rgb: &[u8], width: usize, height: usize) -> super::super::PartitionPlan {
        super::super::plan_rgb(
            rgb,
            width,
            height,
            2f64.sqrt(),
            8_000_000,
            20_000,
            2_000_000,
            1000,
        )
        .unwrap()
    }

    #[test]
    /// 奇数原图坐标的1px线在缩略分析后仍精确回到线顶，合并单元格只可在完整行组外切。
    fn partitions_complete_rows_and_respects_rowspans() {
        for merged in [false, true] {
            let (rgb, width, height) = fixture(merged, true);
            let result = plan(&rgb, width, height);
            assert!(
                result.table_boundaries.len() >= 2,
                "{merged}: {:?}",
                result.cuts
            );
            for [start, end] in result.table_boundaries {
                assert_eq!(end, start + 1);
                assert_eq!((start - 101) % if merged { 300 } else { 100 }, 0);
            }
            assert!(result.tall_regions.is_empty());
        }
    }

    #[test]
    /// 空网格与接触网格的折线不能被当作可分页表格，连接边框的文字也不能被静默去线。
    fn rejects_empty_grid_connected_plot_and_touching_text() {
        let (empty, width, height) = fixture(false, false);
        assert!(plan(&empty, width, height).table_boundaries.is_empty());
        let (mut plot, _, _) = fixture(false, true);
        for y in 102..2901 {
            let x = 42 + (y - 102) * 718 / 2799;
            black(&mut plot, width, [x, y, x + 2, y + 1]);
        }
        assert!(plan(&plot, width, height).table_boundaries.is_empty());
        let (mut touching, _, _) = fixture(false, true);
        black(&mut touching, width, [75, 101, 77, 133]);
        assert!(plan(&touching, width, height).table_boundaries.is_empty());
    }

    #[test]
    /// 原图校验可看见缩略几何之外的边界笔画，也明确拒绝缺失一列横线的合并边界。
    fn original_check_rejects_partial_rule_and_nearby_ink() {
        let (mut rgb, width, height) = fixture(false, true);
        let region = Component {
            x0: 41,
            y0: 101,
            x1: 762,
            y1: 2902,
            pixels: 0,
        };
        let grid = Grid {
            columns: vec![[41, 42], [221, 222], [501, 502], [761, 762]],
            rows: vec![],
        };
        assert_eq!(
            original_boundary(
                &rgb,
                width,
                height,
                &region,
                &grid,
                [1101, 1102],
                1,
                &vec![false; width]
            ),
            Some([1101, 1102])
        );
        black(&mut rgb, width, [300, 1100, 304, 1101]);
        assert!(
            original_boundary(
                &rgb,
                width,
                height,
                &region,
                &grid,
                [1101, 1102],
                1,
                &vec![false; width]
            )
            .is_none()
        );
        let (mut rgb, _, _) = fixture(false, true);
        rgb[(1101 * width + 42) * 3..(1101 * width + 221) * 3].fill(255);
        assert!(
            original_boundary(
                &rgb,
                width,
                height,
                &region,
                &grid,
                [1101, 1102],
                1,
                &vec![false; width]
            )
            .is_none()
        );
    }

    #[test]
    /// 同一源几何的整数放大不改变完整行边界语义，分析缩放因子变化不能跨合并单元格。
    fn respects_rows_at_larger_analysis_divisor() {
        let (rgb, width, height) = fixture(true, true);
        let factor = 2;
        let mut enlarged = vec![255; width * height * 3 * factor * factor];
        for y in 0..height * factor {
            for x in 0..width * factor {
                let offset = (y * width * factor + x) * 3;
                enlarged[offset..offset + 3].copy_from_slice(pixel(
                    &rgb,
                    width,
                    x / factor,
                    y / factor,
                ));
            }
        }
        let result = plan(&enlarged, width * factor, height * factor);
        assert!(result.table_boundaries.len() >= 2, "{:?}", result.cuts);
        for [start, end] in result.table_boundaries {
            assert_eq!(end, start + factor);
            assert_eq!((start - 101 * factor) % (300 * factor), 0);
        }
    }

    #[test]
    /// 可放进普通页面的短表即使位于长画布中也应整体保留，不增加内部表格切点。
    fn keeps_short_table_on_long_canvas_whole() {
        let (source, width, height) = fixture(false, true);
        let mut rgb = vec![255; source.len()];
        let end = 502;
        rgb[..end * width * 3].copy_from_slice(&source[..end * width * 3]);
        let result = plan(&rgb, width, height);
        assert!(result.table_boundaries.is_empty());
        assert!(result.cuts.iter().all(|&cut| cut <= 101 || cut >= end));
    }

    #[test]
    /// 灰线、灰色表头和排名列会改变局部前景，重建后仍只能在完整合并行组边界分页。
    fn partitions_gray_header_and_column_without_crossing_rowspans() {
        for merged in [false, true] {
            let (mut rgb, width, height) = fixture(merged, true);
            for y in 101..2902 {
                for x in 41..762 {
                    let offset = (y * width + x) * 3;
                    let rule = [41, 221, 501, 761].contains(&x)
                        || ((y - 101) % 100 == 0
                            && (!merged || x >= 221 || (y - 101) % 300 == 0 || y == 2901));
                    if rule {
                        rgb[offset..offset + 3].copy_from_slice(&[162, 169, 177]);
                    } else if (y < 201 || x < 221) && rgb[offset..offset + 3] == [255, 255, 255] {
                        rgb[offset..offset + 3].copy_from_slice(&[234, 236, 240]);
                    }
                }
            }
            let result = plan(&rgb, width, height);
            assert!(
                result.table_boundaries.len() >= 2,
                "{merged}: {:?}",
                result.cuts
            );
            for [start, end] in result.table_boundaries {
                assert_eq!(end, start + 1);
                assert_eq!((start - 101) % if merged { 300 } else { 100 }, 0);
            }
        }
    }

    #[test]
    /// 全表高固定背景分界可通过，但只在切缝附近稳定的竖笔画必须拒绝。
    fn distinguishes_full_height_background_edge_from_local_stroke() {
        let (mut rgb, width, height) = fixture(false, true);
        for y in 0..height {
            for x in 780..width {
                rgb[(y * width + x) * 3..(y * width + x + 1) * 3].copy_from_slice(&[248, 249, 250]);
            }
        }
        let region = Component {
            x0: 41,
            y0: 101,
            x1: 762,
            y1: 2902,
            pixels: 0,
        };
        let grid = Grid {
            columns: vec![[41, 42], [221, 222], [501, 502], [761, 762]],
            rows: vec![],
        };
        let edges = stable_outer_edges(&rgb, width, height, &region, 1);
        assert_eq!(
            original_boundary(&rgb, width, height, &region, &grid, [1101, 1102], 1, &edges),
            Some([1101, 1102])
        );
        black(&mut rgb, width, [790, 1090, 793, 1110]);
        let edges = stable_outer_edges(&rgb, width, height, &region, 1);
        assert!(
            original_boundary(&rgb, width, height, &region, &grid, [1101, 1102], 1, &edges)
                .is_none()
        );
    }

    #[test]
    /// 缩略图可能吞掉近白的细笔画，原图净空检查仍不能将8档对比的笔画当成背景。
    fn original_check_rejects_faint_ink() {
        let (mut rgb, width, height) = fixture(false, true);
        let region = Component {
            x0: 41,
            y0: 101,
            x1: 762,
            y1: 2902,
            pixels: 0,
        };
        let grid = Grid {
            columns: vec![[41, 42], [221, 222], [501, 502], [761, 762]],
            rows: vec![],
        };
        rgb[(1100 * width + 300) * 3..(1100 * width + 304) * 3].fill(247);
        assert!(
            original_boundary(
                &rgb,
                width,
                height,
                &region,
                &grid,
                [1101, 1102],
                1,
                &vec![false; width]
            )
            .is_none()
        );
    }
    const W: usize = 320;
    const H: usize = 1500;

    /// 画带真实字形的两列表，跨列表头断开中线；跨行变体让局部横线覆盖中央一半的探测区。
    fn two_columns(ink: u8, rowspan: bool, text: bool) -> Vec<[u8; 3]> {
        let mut pixels = vec![[255; 3]; W * H];
        for (y, row) in pixels.as_chunks_mut::<W>().0.iter_mut().enumerate() {
            row[312..].fill([248, 249, 250]);
            if !(100..1402).contains(&y) {
                continue;
            }
            let (band, dy) = ((y - 100) / 100, (y - 100) % 100);
            let colspan = !rowspan && [0, 6].contains(&band);
            let bg = if colspan { 250u8 } else { 255 };
            row[20..302].fill([bg; 3]);
            for x in [20, 74, 300] {
                if x == 74 && colspan {
                    continue;
                }
                row[x..x + 2].fill([ink; 3]);
                if dy == 2 || dy == 99 {
                    row[x + 2] = [bg - 2; 3];
                    row[x + 3] = [bg - 3; 3];
                }
            }
            if dy < 2 {
                let left = if rowspan && band % 3 != 0 && band != 13 {
                    74
                } else {
                    20
                };
                row[left..302].fill([ink; 3]);
            }
            if text && (35..51).contains(&dy) {
                for x in [42, 116] {
                    let width = if !(38..48).contains(&dy) { 12 } else { 3 };
                    row[x..x + width].fill([20; 3]);
                }
            }
        }
        pixels
    }

    /// 以生产连通组件调用原图检测器，可逐条断言未被动态规划选用的边界及保护情况。
    fn original_rules(
        pixels: &[[u8; 3]],
        protected: &[[usize; 2]],
        mut budget: usize,
        capacity: usize,
    ) -> Result<Vec<[usize; 2]>, String> {
        use super::super::RunComponents;
        let mut scanner = RunComponents::new(W, W * H, 250_000)?;
        visit_foreground_rows(pixels.as_flattened(), W, H, W / 32, 8, |_, row| {
            scanner.push(row)
        })?;
        let components = scanner.finish();
        let mut rules = Vec::new();
        tall_table_row_boundaries(
            pixels.as_flattened(),
            W,
            0..H,
            W,
            1,
            &components.iter().collect::<Vec<_>>(),
            protected,
            &mut budget,
            capacity,
            &mut rules,
        )?;
        Ok(rules)
    }

    #[test]
    /// 浅灰线和黑线都须保留跨列表头两侧的切点，原图顶边及其两行像素完整归入下一页。
    fn recovers_faint_and_black_rules_beside_colspans() {
        let expected: Vec<_> = (200..1400).step_by(100).map(|y| [y, y + 2]).collect();
        for ink in [237, 0] {
            let pixels = two_columns(ink, false, true);
            assert_eq!(
                original_rules(&pixels, &[], W * H * 32, 200).unwrap(),
                expected
            );
            let result = plan(pixels.as_flattened(), W, H);
            assert!(result.table_boundaries.len() >= 2);
            assert!(result.table_boundaries.iter().all(|r| expected.contains(r)));
            assert!(result.soft_boundaries.is_empty());
            assert_eq!(
                result.cuts[1..result.cuts.len() - 1],
                result
                    .table_boundaries
                    .iter()
                    .map(|r| r[0])
                    .collect::<Vec<_>>()
            );
        }
    }

    #[test]
    /// 部分横线虽占大半页宽，表外净空仍可发现左竖框，只准在跨行单元格的完整外边切开。
    fn original_rules_reject_partial_rowspan_borders() {
        let pixels = two_columns(237, true, true);
        assert_eq!(
            original_rules(&pixels, &[], W * H * 32, 200).unwrap(),
            [[400, 402], [700, 702], [1000, 1002], [1300, 1302]]
        );
    }

    #[test]
    /// 空网格没有字形证据；斜线、短而触框的黑笔画及八档对比的浅色笔画均须否决整表。
    fn original_rules_reject_empty_plots_and_touching_ink() {
        let scan = |p: &[[u8; 3]]| original_rules(p, &[], W * H * 32, 200).unwrap();
        assert!(scan(&two_columns(237, false, false)).is_empty());
        for ink in [0, 247] {
            let mut p = two_columns(237, false, true);
            for y in 202..if ink == 0 { 234 } else { 203 } {
                p[y * W + 97..y * W + 99].fill([ink; 3]);
            }
            assert!(scan(&p).is_empty(), "ink={ink}");
        }
        let mut p = two_columns(237, false, true);
        for y in 102..1400 {
            let x = 45 + (y - 102) * 210 / 1300;
            p[y * W + x..y * W + x + 2].fill([0; 3]);
        }
        assert!(scan(&p).is_empty());
    }

    #[test]
    /// 双侧已认证竖线间的整行抗锯齿过渡归下一页；保护范围覆盖过渡像素也须排除整条横线。
    fn original_rules_include_the_antialiased_top_edge() {
        let mut p = two_columns(0, false, true);
        for x in (22..74).chain(76..300) {
            p[599 * W + x] = [125; 3];
        }
        let rules = original_rules(&p, &[], W * H * 32, 200).unwrap();
        assert!(rules.contains(&[599, 602]) && !rules.contains(&[600, 602]));
        let protected = original_rules(&p, &[[599, 600]], W * H * 32, 200).unwrap();
        assert!(protected.iter().all(|r| r[1] != 602));
    }

    #[test]
    /// 整个灰色正文带都受保护时，在有限分析预算下直接保留整页。
    fn fully_protected_rows_preserve_table_evidence_budget() {
        let (width, height) = (768, 2304);
        let mut rgb = vec![255; width * height * 3];
        for row in rgb.chunks_exact_mut(width * 3) {
            row[96 * 3..672 * 3].fill(128);
        }
        let plan = super::super::plan_rgb_protected(
            &rgb,
            width,
            height,
            2f64.sqrt(),
            24_000,
            20_000,
            2_000_000,
            1000,
            &[[0, height]],
            None,
        )
        .unwrap();
        assert_eq!(plan.cuts, [0, height]);
    }

    #[test]
    /// 原生禁区只与横线第二行重叠也不得切；像素或候选预算耗尽必须返回资源错误。
    fn original_rules_respect_protection_and_shared_limits() {
        let p = two_columns(237, false, true);
        let rules = original_rules(&p, &[[701, 702]], W * H * 32, 200).unwrap();
        assert!(rules.contains(&[300, 302]) && rules.contains(&[1100, 1102]));
        assert!(!rules.contains(&[700, 702]));
        for (budget, capacity) in [(5, 200), (W * H * 32, 1)] {
            assert!(
                original_rules(&p, &[], budget, capacity)
                    .unwrap_err()
                    .starts_with("resource_limit:")
            );
        }
    }
}
