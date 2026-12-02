//! 灰色表头会产生阈值光晕；用连续线核心与单元格多数背景重新核验网格。

use super::{charge, explains_component, geometry, pixel, text_cells, Component, Grid};
use crate::image_partition::RunComponents;

/// 从每列最长的连续前景中提取细竖线，共同区间仍要求逐像素连续而非百分比覆盖。
fn core(
    mask: &[u8],
    width: usize,
    region: &Component,
    minimum: usize,
    thickness: usize,
) -> Option<Component> {
    let mut tracks = Vec::new();
    for x in region.x0..region.x1 {
        let mut best = [0, 0];
        let mut start = region.y0;
        for y in region.y0..=region.y1 {
            if y == region.y1 || mask[y * width + x] & 1 == 0 {
                if y - start > best[1] - best[0] {
                    best = [start, y];
                }
                start = y + 1;
            }
        }
        if best[1] - best[0] >= minimum {
            tracks.push([x, best[0], x + 1, best[1]]);
        }
    }
    let mut groups: Vec<[usize; 4]> = Vec::new();
    for track in tracks {
        if let Some(last) = groups.last_mut() {
            let top = last[1].max(track[1]);
            let bottom = last[3].min(track[3]);
            if last[2] == track[0] && bottom.saturating_sub(top) >= minimum {
                last[1] = top;
                last[2] = track[2];
                last[3] = bottom;
                continue;
            }
        }
        groups.push(track);
    }
    groups.retain(|line| line[2] - line[0] <= thickness);
    if groups.len() < 3 {
        return None;
    }
    let y0 = groups.iter().map(|line| line[1]).max()?;
    let y1 = groups.iter().map(|line| line[3]).min()?;
    let x0 = groups.first()?[0];
    let x1 = groups.last()?[2];
    if y1.saturating_sub(y0) < minimum || x1 - x0 < width / 2 {
        return None;
    }
    Some(Component {
        x0,
        y0,
        x1,
        y1,
        pixels: 0,
    })
}

/// 有限均匀采样的Boyer-Moore候选必须通过绝对多数复核，复杂背景不会被猜成空白。
fn background(rgb: &[u8], width: usize, rect: [usize; 4]) -> Option<[u8; 3]> {
    let [x0, y0, x1, y1] = rect;
    let (nx, ny) = ((x1 - x0).min(8), (y1 - y0).min(8));
    if nx == 0 || ny == 0 {
        return None;
    }
    let mut samples = Vec::with_capacity(nx * ny);
    let mut candidate = [0; 3];
    let mut balance = 0;
    for iy in 0..ny {
        let y = y0 + (2 * iy + 1) * (y1 - y0) / (2 * ny);
        for ix in 0..nx {
            let x = x0 + (2 * ix + 1) * (x1 - x0) / (2 * nx);
            let value: [u8; 3] = pixel(rgb, width, x, y).try_into().unwrap();
            samples.push(value);
            if balance == 0 {
                candidate = value;
                balance = 1;
            } else if candidate == value {
                balance += 1;
            } else {
                balance -= 1;
            }
        }
    }
    (samples.iter().filter(|&&value| value == candidate).count() * 2 > samples.len())
        .then_some(candidate)
}

/// 逐行重建规则线与相对单元格背景的实际字形，不保留第二幅全尺寸掩码。
fn cleaned_components(
    rgb: &[u8],
    width: usize,
    region: &Component,
    grid: &Grid,
    horizontal: &[[usize; 4]],
    max_runs: usize,
) -> Result<Option<Vec<Component>>, String> {
    let column_count = grid.columns.len() - 1;
    let mut cell_count = 0;
    let mut backgrounds = Vec::with_capacity(column_count);
    for columns in grid.columns.windows(2) {
        // 背景按真实单元格取样；其他列的部分横线不能把跨行单元格一并拆开。
        let borders: Vec<_> = horizontal
            .iter()
            .filter(|line| line[0] <= columns[0][0] && line[2] >= columns[1][1])
            .map(|line| [line[1], line[3]])
            .collect();
        let mut cells = Vec::new();
        for rows in borders.windows(2) {
            if rows[0][1] >= rows[1][0] {
                return Ok(None);
            }
            cell_count += 1;
            if cell_count > 250_000 {
                return Err("resource_limit: table cell budget exceeded".into());
            }
            let Some(color) = background(
                rgb,
                width,
                [columns[0][1], rows[0][1], columns[1][0], rows[1][0]],
            ) else {
                return Ok(None);
            };
            cells.push(([rows[0][1], rows[1][0]], color));
        }
        if cells.is_empty() {
            return Ok(None);
        }
        backgrounds.push(cells);
    }
    let rw = region.x1 - region.x0;
    let mut vertical = vec![0u8; rw];
    for &[a, b] in &grid.columns {
        vertical[a - region.x0..b - region.x0].fill(1);
    }
    let mut line = vertical.clone();
    let mut active = Vec::<usize>::new();
    let mut next = 0;
    let mut current_cells = vec![0usize; column_count];
    let mut scanner = RunComponents::new(rw, max_runs, 250_000)?;
    for y in region.y0..region.y1 {
        line.copy_from_slice(&vertical);
        while next < horizontal.len() && horizontal[next][1] <= y {
            active.push(next);
            next += 1;
        }
        active.retain(|&index| horizontal[index][3] > y);
        for &index in &active {
            let rect = horizontal[index];
            line[rect[0] - region.x0..rect[2] - region.x0].fill(1);
        }
        for (column, pair) in grid.columns.windows(2).enumerate() {
            let cells = &backgrounds[column];
            let index = &mut current_cells[column];
            while *index + 1 < cells.len() && cells[*index].0[1] <= y {
                *index += 1;
            }
            let (span, color) = cells[*index];
            if span[0] <= y && y < span[1] {
                for x in pair[0][1]..pair[1][0] {
                    if line[x - region.x0] == 0 {
                        let value = pixel(rgb, width, x, y);
                        line[x - region.x0] = u8::from(
                            (0..3).any(|channel| value[channel].abs_diff(color[channel]) > 4),
                        );
                    }
                }
            } else if line[pair[0][1] - region.x0..pair[1][0] - region.x0].contains(&0) {
                return Ok(None);
            }
        }
        scanner.push(&line)?;
    }
    Ok(Some(
        scanner
            .finish()
            .into_iter()
            .map(|mut item| {
                item.x0 += region.x0;
                item.x1 += region.x0;
                item.y0 += region.y0;
                item.y1 += region.y0;
                item
            })
            .collect(),
    ))
}

/// 灰底回退仍须通过精确网格解释和文字单元格检查，不豁免触线笔画或跨行关系。
#[allow(clippy::too_many_arguments)]
pub(super) fn refined_grid(
    rgb: &[u8],
    mask: &mut [u8],
    width: usize,
    region: &Component,
    minimum: usize,
    thickness: usize,
    max_runs: usize,
    remaining: &mut usize,
) -> Result<Option<(Component, Grid)>, String> {
    charge(
        remaining,
        (region.x1 - region.x0) * (region.y1 - region.y0) * 8,
    )?;
    let Some(region) = core(mask, width, region, minimum, thickness) else {
        return Ok(None);
    };
    let Some((grid, horizontal)) = geometry(mask, width, &region, thickness)? else {
        return Ok(None);
    };
    let Some(components) = cleaned_components(rgb, width, &region, &grid, &horizontal, max_runs)?
    else {
        return Ok(None);
    };
    let Some(component) = components.iter().find(|item| {
        item.x0 == region.x0 && item.x1 == region.x1 && item.y0 == region.y0 && item.y1 == region.y1
    }) else {
        return Ok(None);
    };
    charge(remaining, components.len())?;
    let refs: Vec<_> = components.iter().collect();
    let explained = explains_component(mask, width, component, &grid.columns, &horizontal);
    let text = text_cells(&refs, component, &grid, width);
    if !explained || !text {
        return Ok(None);
    }
    Ok(Some((component.clone(), grid)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    /// 恰好各半的背景没有绝对多数，不能擦掉棋盘的一半来制造可用表格。
    fn rejects_uncertain_background() {
        let mut rgb = vec![0u8; 8 * 8 * 3];
        for y in 0..8 {
            for x in 0..8 {
                if (x + y) % 2 == 0 {
                    rgb[(y * 8 + x) * 3..(y * 8 + x + 1) * 3].fill(255);
                }
            }
        }
        assert_eq!(background(&rgb, 8, [0, 0, 8, 8]), None);
        rgb[..3].fill(0);
        assert_eq!(background(&rgb, 8, [0, 0, 8, 8]), Some([0, 0, 0]));
    }
}
