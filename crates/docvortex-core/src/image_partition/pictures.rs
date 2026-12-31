//! 用有界颜色区域和已有图形组件保护照片的低纹理背景，不依赖额外图像库。

use super::{Component, RunComponents};

/// 将RGB高四位作为粗颜色桶，容量固定，不建立完整24位像素直方图。
fn coarse_color(pixel: &[u8]) -> usize {
    ((pixel[0] as usize >> 4) << 8) | ((pixel[1] as usize >> 4) << 4) | (pixel[2] as usize >> 4)
}

/// 在粗桶内按低四位精化众数，防止白色背景被同桶浅灰像素拉成均值。
fn fine_color(pixel: &[u8]) -> usize {
    ((pixel[0] as usize & 15) << 8) | ((pixel[1] as usize & 15) << 4) | (pixel[2] as usize & 15)
}

/// 同频时固定选较小桶号，保证不同平台的背景选择一致。
fn mode(counts: &[usize]) -> usize {
    counts
        .iter()
        .enumerate()
        .max_by_key(|&(index, count)| (*count, std::cmp::Reverse(index)))
        .map(|(index, _)| index)
        .unwrap_or(0)
}

/// 保存全局主色及具有全图支持的首尾主色，细边框不能单独决定背景。
pub(super) fn backgrounds(rgb: &[u8], width: usize, height: usize) -> Vec<[u8; 3]> {
    let mut global = vec![0usize; 4096];
    let mut top = vec![0usize; 4096];
    let mut bottom = vec![0usize; 4096];
    let rows = (width / 16).max(1).min(height);
    for (index, pixel) in rgb.as_chunks::<3>().0.iter().enumerate() {
        let bin = coarse_color(pixel);
        global[bin] += 1;
        let y = index / width;
        if y < rows {
            top[bin] += 1;
        }
        if y >= height - rows {
            bottom[bin] += 1;
        }
    }
    let mut bins = vec![mode(&global)];
    for bin in [mode(&top), mode(&bottom)] {
        if global[bin] >= (width * height).div_ceil(16) && !bins.contains(&bin) {
            bins.push(bin);
        }
    }
    let mut fine = vec![vec![0usize; 4096]; bins.len()];
    for pixel in rgb.as_chunks::<3>().0 {
        if let Some(index) = bins.iter().position(|&bin| bin == coarse_color(pixel)) {
            fine[index][fine_color(pixel)] += 1;
        }
    }
    bins.into_iter()
        .zip(fine)
        .map(|(coarse, fine)| {
            let refined = mode(&fine);
            [
                (((coarse >> 8) << 4) | (refined >> 8)) as u8,
                ((((coarse >> 4) & 15) << 4) | ((refined >> 4) & 15)) as u8,
                (((coarse & 15) << 4) | (refined & 15)) as u8,
            ]
        })
        .collect()
}

/// 三通道均参与背景差异，避免等亮度颜色变化在灰度统计中消失。
fn painted(pixel: &[u8], background: &[u8; 3]) -> bool {
    (0..3).any(|channel| pixel[channel].abs_diff(background[channel]) > 6)
}

/// 矩形四边均需有颜色支持，不能只凭物体不规则轮廓的外接框扩大图片范围。
fn supported_edges(rgb: &[u8], width: usize, region: &Component, background: &[u8; 3]) -> bool {
    let mut hit = [0usize; 4];
    let mut total = [0usize; 4];
    for y in region.y0..region.y1 {
        for x in region.x0..region.x1 {
            let edges = [
                x < region.x0 + 2,
                x + 2 >= region.x1,
                y < region.y0 + 2,
                y + 2 >= region.y1,
            ];
            if !edges.iter().any(|&value| value) {
                continue;
            }
            let offset = (y * width + x) * 3;
            let is_painted = painted(&rgb[offset..offset + 3], background);
            for side in 0..4 {
                if edges[side] {
                    total[side] += 1;
                    hit[side] += usize::from(is_painted);
                }
            }
        }
    }
    (0..4).all(|side| hit[side] * 5 >= total[side] * 3)
}

/// 现有局部前景需提供图形或跨区域横向纹理；彩色文字卡片本身不是图片证据。
fn graphic_evidence(
    region: &Component,
    components: &[Component],
    width: usize,
    height: usize,
    remaining_checks: &mut usize,
) -> Result<bool, String> {
    let rw = region.x1 - region.x0;
    let rh = region.y1 - region.y0;
    let area = rw * rh;
    let canvas = rw * 5 >= width * 4 && rh * 5 >= height * 4;
    // 局部阈值会在矩形外形成光晕；允许少量外溢，但扣除边缘带后仍需有主体像素。
    let inset = (width / 32)
        .clamp(4, 24)
        .min((rw - 1) / 3)
        .min((rh - 1) / 3);
    let mut wide = 0usize;
    let mut wide_first = usize::MAX;
    let mut wide_last = 0usize;
    let mut glyphs = 0usize;
    for item in components {
        if *remaining_checks == 0 {
            return Err("resource_limit: picture evidence budget exceeded".into());
        }
        *remaining_checks -= 1;
        let w = item.x1 - item.x0;
        let h = item.y1 - item.y0;
        let overlap = item
            .x1
            .min(region.x1)
            .saturating_sub(item.x0.max(region.x0))
            * item
                .y1
                .min(region.y1)
                .saturating_sub(item.y0.max(region.y0));
        if overlap * 5 < w * h * 4 {
            continue;
        }
        let inner = item
            .x1
            .min(region.x1 - inset)
            .saturating_sub(item.x0.max(region.x0 + inset))
            * item
                .y1
                .min(region.y1 - inset)
                .saturating_sub(item.y0.max(region.y0 + inset));
        let interior_pixels = item.pixels.saturating_sub(w * h - inner);
        // 棋盘等周期纹理可能只留下稀疏连通轮廓；它必须明显离开至少一侧边框，
        // 且像素量超过普通矩形轮廓，不能靠一圈面板边缘获得图片资格。
        let separated = item.x0 >= region.x0 + inset * 2
            || item.x1 + inset * 2 <= region.x1
            || item.y0 >= region.y0 + inset * 2
            || item.y1 + inset * 2 <= region.y1;
        let complex_interior =
            !canvas && separated && item.pixels >= 4 * (w + h) && item.pixels * 64 >= w * h;
        if w * 6 >= width
            && h * 8 >= width
            && (interior_pixels * 12 >= w * h || complex_interior)
            && (!canvas || w * h * 4 >= area)
        {
            return Ok(true);
        }
        if w * 5 >= rw * 3 && h * 8 <= rw {
            wide += 1;
            wide_first = wide_first.min(item.y0);
            wide_last = wide_last.max(item.y1);
        }
        if w <= width / 12 && h <= width / 12 && h >= 2 && item.pixels >= 3 {
            glyphs += 1;
        }
    }
    Ok(wide >= 3 && glyphs <= 12 && (wide_last - wide_first) * 4 >= rh)
}

/// 复用游程统计颜色连通区，只返回少量通过填充率、边缘和图形复核的保护矩形。
pub(super) fn picture_regions(
    rgb: &[u8],
    width: usize,
    height: usize,
    components: &[Component],
    max_runs: usize,
    backgrounds: &[[u8; 3]],
) -> Result<Vec<Component>, String> {
    let mut result: Vec<Component> = Vec::new();
    let mut remaining_checks = max_runs.saturating_mul(4);
    for background in backgrounds {
        let mut scanner = RunComponents::new(width, max_runs, 250_000)?;
        let mut row = vec![0u8; width];
        for y in 0..height {
            for (x, value) in row.iter_mut().enumerate() {
                let offset = (y * width + x) * 3;
                *value = u8::from(painted(&rgb[offset..offset + 3], background));
            }
            scanner.push(&row)?;
        }
        for region in scanner.finish() {
            let w = region.x1 - region.x0;
            let h = region.y1 - region.y0;
            if w * 4 < width || h * 8 < width || region.pixels * 10 < w * h * 7 {
                continue;
            }
            if !supported_edges(rgb, width, &region, background)
                || !graphic_evidence(&region, components, width, height, &mut remaining_checks)?
            {
                continue;
            }
            if !result.iter().any(|old| {
                old.x0 == region.x0
                    && old.y0 == region.y0
                    && old.x1 == region.x1
                    && old.y1 == region.y1
            }) {
                result.push(region);
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image_partition::visit_foreground_rows;

    /// 生成有文字或图形的独立着色面板，同时使用真实局部扫描提供第二路证据。
    fn fixture(text: bool, dark: bool, framed: bool) -> (Vec<u8>, Vec<Component>) {
        let (width, height) = (240usize, 900usize);
        let background = if dark { [24, 24, 24] } else { [255, 255, 255] };
        let mut rgb = background.repeat(width * height);
        for y in 100..700 {
            for x in 20..220 {
                let value = if text {
                    if y % 30 < 10 && x % 12 < 5 {
                        [20, 20, 20]
                    } else {
                        [180, 205, 230]
                    }
                } else if y < 300 {
                    [100, 140, 180]
                } else if (x / 9 + y / 9) % 2 == 0 {
                    [40, 80, 110]
                } else {
                    [170, 200, 40]
                };
                rgb[(y * width + x) * 3..(y * width + x) * 3 + 3].copy_from_slice(&value);
            }
        }
        if framed {
            for y in 0..height {
                for x in 0..width {
                    if x < 15 || x >= width - 15 || y < 15 || y >= height - 15 {
                        rgb[(y * width + x) * 3..(y * width + x) * 3 + 3].fill(0);
                    }
                }
            }
        }
        let mut scanner = RunComponents::new(width, width * height, 250_000).unwrap();
        visit_foreground_rows(&rgb, width, height, 7, 8, |_, row| scanner.push(row)).unwrap();
        (rgb, scanner.finish())
    }

    #[test]
    /// 照片的平坦顶部与有纹理主体属于同一个矩形，亮暗画布都应保留完整范围。
    fn keeps_flat_part_with_graphic_subject() {
        for dark in [false, true] {
            let (rgb, components) = fixture(false, dark, false);
            let regions = picture_regions(
                &rgb,
                240,
                900,
                &components,
                240 * 900,
                &backgrounds(&rgb, 240, 900),
            )
            .unwrap();
            assert!(
                regions.iter().any(|region| region.x0 == 20
                    && region.x1 == 220
                    && region.y0 == 100
                    && region.y1 == 700),
                "dark={dark}, backgrounds={:?}, regions={regions:?}, components={components:?}",
                backgrounds(&rgb, 240, 900),
            );
        }
    }

    #[test]
    /// 稠密背景不等于图片，长文字面板和黑框文档都不能仅因颜色连通而禁止分页。
    fn does_not_protect_text_panels_or_document_frame() {
        for dark in [false, true] {
            for framed in [false, true] {
                let (rgb, components) = fixture(true, dark, framed);
                let regions = picture_regions(
                    &rgb,
                    240,
                    900,
                    &components,
                    240 * 900,
                    &backgrounds(&rgb, 240, 900),
                )
                .unwrap();
                assert!(
                    regions.is_empty(),
                    "dark={dark}, framed={framed}, regions={regions:?}, large={:?}",
                    components
                        .iter()
                        .filter(|item| item.x1 - item.x0 > 40)
                        .collect::<Vec<_>>()
                );
            }
        }
    }
}
