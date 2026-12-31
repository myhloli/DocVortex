//! 从受控分辨率证据生成安全候选，再以有界动态规划选择原图整数切点。

use super::{Component, RunComponents, visit_foreground_rows};
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct PartitionPlan {
    pub cuts: Vec<usize>,
    pub tall_regions: Vec<[usize; 2]>,
    pub short_regions: Vec<[usize; 2]>,
    pub analysis_size: [usize; 2],
    pub component_count: usize,
    pub candidate_count: usize,
    pub rejected_count: usize,
    pub evaluated_edges: usize,
    pub largest_components: Vec<[usize; 5]>,
    pub picture_regions: Vec<[usize; 4]>,
    pub heading_relations: Vec<[usize; 2]>,
    pub soft_boundaries: Vec<[usize; 2]>,
    pub table_boundaries: Vec<[usize; 2]>,
}

#[derive(Clone, Debug)]
struct Candidate {
    y: usize,
    penalty: u64,
}

#[derive(Clone, Debug)]
struct State {
    empty: usize,
    tall: usize,
    short: usize,
    cost: u128,
    pages: usize,
    previous: usize,
}

/// 使用整数面积平均生成受控分析图，原 RGB 字节始终只读且不用于 PDF 重编码。
pub fn analysis_image(
    rgb: &[u8],
    width: usize,
    height: usize,
    max_pixels: usize,
) -> Result<(Vec<u8>, usize, usize, usize), String> {
    if width == 0
        || height == 0
        || width.checked_mul(height).and_then(|n| n.checked_mul(3)) != Some(rgb.len())
    {
        return Err("invalid RGB dimensions or buffer length".into());
    }
    if max_pixels == 0 {
        return Err("invalid analysis pixel budget".into());
    }
    let mut divisor = width.div_ceil(768).max(1);
    while width
        .div_ceil(divisor)
        .checked_mul(height.div_ceil(divisor))
        .ok_or("analysis size overflow")?
        > max_pixels
    {
        divisor = divisor.checked_add(1).ok_or("analysis scale overflow")?;
    }
    let (aw, ah) = (width.div_ceil(divisor), height.div_ceil(divisor));
    if width >= 64 && aw < 64 {
        return Err("resource_limit: analysis budget cannot retain minimum text evidence".into());
    }
    let mut result = vec![
        0u8;
        aw.checked_mul(ah)
            .and_then(|n| n.checked_mul(3))
            .ok_or("analysis size overflow")?
    ];
    for ay in 0..ah {
        let y0 = ay * divisor;
        let y1 = (y0 + divisor).min(height);
        for ax in 0..aw {
            let x0 = ax * divisor;
            let x1 = (x0 + divisor).min(width);
            let mut sums = [0u64; 3];
            for y in y0..y1 {
                for x in x0..x1 {
                    let offset = (y * width + x) * 3;
                    for channel in 0..3 {
                        sums[channel] += rgb[offset + channel] as u64;
                    }
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u64;
            for channel in 0..3 {
                result[(ay * aw + ax) * 3 + channel] = ((sums[channel] + count / 2) / count) as u8;
            }
        }
    }
    Ok((result, aw, ah, divisor))
}

/// 仅将贯穿长页的极细竖装饰线或贴边外框视作非正文证据，保留原图全部像素。
fn decoration(item: &Component, width: usize, height: usize) -> bool {
    let w = item.x1 - item.x0;
    let h = item.y1 - item.y0;
    // 扫描阴影距纸边有少量空隙，缩略图向上取整还会增加一列；按页宽限制容差。
    let edge_margin = (width / 100).max(2);
    (w <= 2 && h > width * 3)
        || (item.x0 <= edge_margin
            && item.x1 + edge_margin >= width
            && item.y0 <= edge_margin
            && item.y1 + edge_margin >= height
            && item.pixels <= 12 * (w + h))
}

/// 宽且稠密的非背景横段提供面板边缘证据，允许面板纹理留孔但不接受零散字形。
fn has_painted_panel_edge(row: &[u8], background: &[u8; 3], minimum: usize) -> bool {
    let mut first = None;
    let mut last = 0;
    let mut count = 0;
    for (x, pixel) in row.as_chunks::<3>().0.iter().enumerate() {
        if (0..3).any(|channel| pixel[channel].abs_diff(background[channel]) > 6) {
            first.get_or_insert(x);
            last = x + 1;
            count += 1;
        }
    }
    first.is_some_and(|first| last - first >= minimum && count * 10 >= (last - first) * 7)
}

/// 精确背景带还须被上下独立面板的连续边缘夹住，不能把标题下方留白当作该类分隔。
fn between_painted_panels(
    rgb: &[u8],
    width: usize,
    height: usize,
    y: usize,
    radius: usize,
    background: &[u8; 3],
) -> bool {
    for above in [true, false] {
        let mut found = false;
        for distance in 1..=radius {
            let Some(neighbor) = (if above {
                y.checked_sub(distance)
            } else {
                y.checked_add(distance).filter(|&row| row < height)
            }) else {
                break;
            };
            let row = &rgb[neighbor * width * 3..(neighbor + 1) * width * 3];
            if row
                .as_chunks::<3>()
                .0
                .iter()
                .all(|pixel| pixel == background)
            {
                continue;
            }
            let second = if above {
                neighbor.checked_sub(1)
            } else {
                neighbor.checked_add(1).filter(|&row| row < height)
            };
            found = has_painted_panel_edge(row, background, (width / 4).max(1))
                && second.is_some_and(|second| {
                    has_painted_panel_edge(
                        &rgb[second * width * 3..(second + 1) * width * 3],
                        background,
                        (width / 4).max(1),
                    )
                });
            break;
        }
        if !found {
            return false;
        }
    }
    true
}

/// 组件覆盖保护笔画；原图证实的整行画布背景可解除伪连接，但不能覆盖图片保护。
fn free_bands<F>(
    components: &[Component],
    pictures: &[Component],
    width: usize,
    height: usize,
    mut is_canvas_row: F,
) -> Vec<[usize; 2]>
where
    F: FnMut(usize) -> bool,
{
    let mut events = vec![0i32; height + 1];
    for item in components {
        if decoration(item, width, height) {
            continue;
        }
        events[item.y0] += 1;
        events[item.y1] -= 1;
    }
    let mut active = 0i32;
    let mut start = None;
    let mut bands = Vec::new();
    // 单独按图片区间扫过，避免背景证据清除图片内部的纯色带，也不增设全幅标签。
    let mut picture_spans: Vec<_> = pictures
        .iter()
        .filter(|item| !decoration(item, width, height))
        .collect();
    picture_spans.sort_by_key(|item| (item.y0, item.y1));
    let mut picture_index = 0;
    let mut picture_end = 0;
    for (y, change) in events.iter().take(height).enumerate() {
        active += change;
        while picture_index < picture_spans.len() && picture_spans[picture_index].y0 <= y {
            picture_end = picture_end.max(picture_spans[picture_index].y1);
            picture_index += 1;
        }
        if y >= picture_end && (active == 0 || is_canvas_row(y)) {
            start.get_or_insert(y);
        } else if let Some(first) = start.take()
            && y - first >= 2
        {
            bands.push([first, y]);
        }
    }
    if let Some(first) = start
        && height - first >= 2
    {
        bands.push([first, height]);
    }
    bands
}

/// 在安全空隙中保留端部、中点和均衡页高所需的位置，不能只固定每段的中心。
fn candidates_from_bands(
    bands: &[[usize; 2]],
    divisor: usize,
    width: usize,
    height: usize,
    target: usize,
    max_candidates: usize,
) -> Result<Vec<Candidate>, String> {
    let mut candidates = BTreeMap::new();
    candidates.insert(0, 0u64);
    candidates.insert(height, 0u64);
    if candidates.len() > max_candidates {
        return Err("resource_limit: candidate budget exceeded".into());
    }
    let step = (target / 8).max(1);
    let count = height.div_ceil(target).max(1);
    for &[a, b] in bands {
        let start = (a * divisor + divisor).min(height);
        let end = (b * divisor).saturating_sub(divisor).min(height);
        if start > end {
            continue;
        }
        let base = (width as u64 * 8 / (end - start + 1) as u64).min(600);
        let mut insert = |cut: usize| -> Result<(), String> {
            if cut == 0 || cut == height {
                return Ok(());
            }
            let margin = (cut - a * divisor).min((b * divisor).min(height) - cut);
            let penalty = base + 8usize.saturating_sub(margin) as u64 * 40;
            candidates
                .entry(cut)
                .and_modify(|value| *value = (*value).min(penalty))
                .or_insert(penalty);
            if candidates.len() > max_candidates {
                return Err("resource_limit: candidate budget exceeded".into());
            }
            Ok(())
        };
        for cut in [start, end, start + (end - start) / 2] {
            insert(cut)?;
        }
        let mut y = start.div_ceil(step) * step;
        while y <= end {
            insert(y)?;
            y = y.checked_add(step).ok_or("candidate coordinate overflow")?;
        }
        for pages in count.saturating_sub(1).max(1)..=count + 1 {
            // 平衡网格只补充落在当前安全带内的位置，不引入未经检查的新切缝。
            let first = ((start as u128 * pages as u128) / height as u128) as usize;
            let last = ((end as u128 * pages as u128) / height as u128) as usize + 1;
            for index in first..=last.min(pages) {
                let cut =
                    ((index as u128 * height as u128 + pages as u128 / 2) / pages as u128) as usize;
                if start <= cut && cut <= end {
                    insert(cut)?;
                }
            }
        }
    }
    Ok(candidates
        .into_iter()
        .map(|(y, penalty)| Candidate { y, penalty })
        .collect())
}

/// 横线取其顶边为候选；与已有切点重合时保留较低费用。
fn add_table_candidates(candidates: &mut Vec<Candidate>, rules: &[[usize; 2]]) {
    if !rules.is_empty() {
        candidates.extend(rules.iter().map(|span| Candidate {
            y: span[0],
            penalty: 500,
        }));
        candidates.sort_unstable_by_key(|c| (c.y, c.penalty));
        candidates.dedup_by_key(|c| c.y);
    }
}

/// 取相邻像素三通道中的最大色差，保留等亮度彩色笔画的边缘。
#[inline]
pub(super) fn contrast(a: &[u8; 3], b: &[u8; 3]) -> u8 {
    a[0].abs_diff(b[0])
        .max(a[1].abs_diff(b[1]))
        .max(a[2].abs_diff(b[2]))
}

/// 用原始分辨率的横向边缘排除缩略图吞掉的细字，只豁免已识别的极细页边装饰。
fn original_boundary_is_clear(
    rgb: &[u8],
    width: usize,
    height: usize,
    cut: usize,
    divisor: usize,
    decorations: &[Component],
) -> bool {
    let guard = (width / 500).clamp(2, 6);
    let lower = cut.saturating_sub(guard);
    let upper = (cut + guard).min(height);
    let tolerance = (width / 400).max(1);
    let mut seen: Vec<(usize, bool)> = Vec::new();
    let mut row = Vec::new();
    for y in lower..upper {
        let mut transitions = 0;
        row.clear();
        let pixels = rgb[y * width * 3..(y + 1) * width * 3].as_chunks::<3>().0;
        let mut x = 1;
        while x < width {
            let diff = contrast(&pixels[x], &pixels[x - 1]);
            if diff <= 12 {
                x += 1;
                continue;
            }
            let ignored = decorations.iter().any(|item| {
                let left = item.x0.saturating_mul(divisor).saturating_sub(2);
                let right = (item.x1 * divisor + 2).min(width);
                // 外框仅忽略左右边缘，不能把整个框内部的文字一并忽略。
                let narrow = item.x1 - item.x0 <= 2;
                y / divisor >= item.y0
                    && y / divisor < item.y1
                    && if narrow {
                        x >= left && x <= right
                    } else {
                        x <= left + 4 * divisor || x + 4 * divisor >= right
                    }
            });
            if ignored {
                x += 1;
                continue;
            }
            // 单个低对比噪点的进出边缘只算一次；连续两像素及以上的笔画仍保留双边。
            let impulse = diff <= 28 && x + 1 < width && pixels[x - 1] == pixels[x + 1];
            row.push((x, diff, impulse));
            transitions += if impulse { 2 } else { 1 };
            if transitions > (width / 100).max(6) {
                return false;
            }
            x += if impulse { 2 } else { 1 };
        }
        if row.len() > tolerance
            && (row.iter().any(|&(_, diff, _)| diff > 28)
                || row.windows(2).any(|pair| pair[1].0 - pair[0].0 <= 16))
        {
            return false;
        }
        // 极少且分散的单边阶跃也见于纸边；窄脉冲或成对笔画仍须排除跨行重复。
        let check_repeats = row.len() > tolerance
            || row.iter().any(|edge| edge.2)
            || row.windows(2).any(|pair| pair[1].0 - pair[0].0 <= 16);
        if row.iter().any(|&(x, _, _)| {
            seen.iter()
                .any(|&(old, flagged)| (check_repeats || flagged) && old.abs_diff(x) <= 1)
        }) {
            return false;
        }
        seen.extend(row.iter().map(|edge| (edge.0, check_repeats)));
    }
    true
}

/// 窄线和亮卡边可跨越；贴边单像素痕迹另需逐行证明其余部分为白纸。
#[derive(Clone, Copy, PartialEq, Eq)]
enum VerticalEdge {
    Content,
    Rule,
    PaperMargin,
}

/// 核验静行并返回横向、纵向最大色差，供窄行隙进一步筛选。
fn quiet_interior_row(
    row: &[[u8; 3]],
    above: &[[u8; 3]],
    mask: &[VerticalEdge],
) -> Option<(u8, u8)> {
    let mut max_dx = 0;
    let mut max_dy = 0;
    for (x, pixel) in row.iter().enumerate() {
        if x > 0 && mask[x] != VerticalEdge::Rule {
            max_dx = max_dx.max(contrast(pixel, &row[x - 1]));
        }
        max_dy = max_dy.max(contrast(pixel, &above[x]));
        if max_dy > 10 {
            return None;
        }
        if max_dx > 10 {
            // 画板边线可能只占最外一列。只接受整行重复且其余每个像素均为纯白的行。
            if mask[x] != VerticalEdge::PaperMargin {
                return None;
            }
            let paper = if x == 1 { &row[1..] } else { &row[..x] };
            return (paper.iter().all(|&p| p == [255; 3]) && row == above).then_some((0, 0));
        }
    }
    Some((max_dx, max_dy))
}

/// 扫描整行，只有少量、细窄且两侧都稳定的竖向边缘可以穿过安静带。
fn stationary_vertical_rules(
    pixels: &[[u8; 3]],
    width: usize,
    rows: std::ops::Range<usize>,
    mask: &mut [VerticalEdge],
    budget: &mut usize,
) -> Result<(), String> {
    mask.fill(VerticalEdge::Content);
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for x in 1..width {
        let mut fixed = true;
        for y in rows.clone() {
            *budget = budget
                .checked_sub(1)
                .ok_or("resource_limit: soft boundary pixel budget exceeded")?;
            let i = y * width + x;
            if contrast(&pixels[i], &pixels[i - 1]) <= 10
                || contrast(&pixels[i], &pixels[i - width]) > 10
                || contrast(&pixels[i - 1], &pixels[i - width - 1]) > 10
            {
                fixed = false;
                break;
            }
        }
        if fixed {
            if let Some((_, end)) = spans.last_mut().filter(|(_, end)| x - *end <= 3) {
                *end = x; // 中间至多隔两个非边缘像素。
            } else {
                spans.push((x, x));
            }
        }
    }
    let row = &pixels[rows.start * width..(rows.start + 1) * width];
    let mut rules = Vec::new();
    let mut steps = Vec::new();
    let mut kept = 0;
    for (left, right) in spans {
        if left == right && (left == 1 || right + 1 == width) {
            mask[left] = VerticalEdge::PaperMargin;
            continue;
        }
        if right - left > 8 || right + 1 >= width {
            continue;
        }
        let mut flat = true;
        for y in rows.clone() {
            *budget = budget
                .checked_sub(1)
                .ok_or("resource_limit: soft boundary pixel budget exceeded")?;
            let i = y * width + right + 1;
            if contrast(&pixels[i], &pixels[i - width]) > 10 {
                flat = false;
                break;
            }
        }
        if !flat {
            continue;
        }
        kept += 1;
        if kept > 4 {
            mask.fill(VerticalEdge::Content);
            return Ok(());
        }
        if right > left && contrast(&row[left - 1], &row[right + 1]) <= 16 {
            rules.push((left, right));
        } else {
            steps.push((left, right));
        }
    }
    // 成对细线可视为边框，孤立竖线可能是图中连接线。
    if rules.len() >= 2 {
        for (left, right) in rules {
            mask[left..=right].fill(VerticalEdge::Rule);
        }
    }
    // 单侧色阶只在宽亮纸卡的两条边同时成立时豁免，白底上的实心图块仍需保持完整。
    if let [(l0, l1), (r0, r1)] = steps[..] {
        let (outer, inner) = (&row[l0 - 1], &row[l1 + 1]);
        let (far_inner, far_outer) = (&row[r0 - 1], &row[r1 + 1]);
        let sum = |rgb: &[u8; 3]| rgb.iter().map(|&c| u16::from(c)).sum::<u16>();
        if r0 - l1 >= width / 3
            && contrast(outer, far_outer) <= 16
            && contrast(inner, far_inner) <= 16
            && inner.iter().chain(far_inner).all(|&c| c >= 235)
            && sum(inner) > sum(outer) + 30
            && sum(far_inner) > sum(far_outer) + 30
        {
            mask[l0..=l1].fill(VerticalEdge::Rule);
            mask[r0..=r1].fill(VerticalEdge::Rule);
        }
    }
    Ok(())
}

/// 在已核验的像素静带内部，取最长连续可切区间的中点；原生禁区的端点也可切。
fn tight_band_cut(top: usize, end: usize, protected: &[[usize; 2]]) -> Option<usize> {
    let mut p = protected.partition_point(|span| span[1] <= top + 1);
    let (mut run, mut longest, mut center) = (0, 0, None);
    for cut in top + 1..end {
        while p < protected.len() && protected[p][1] <= cut {
            p += 1;
        }
        if protected.get(p).is_some_and(|span| span[0] < cut) {
            run = 0;
        } else {
            run += 1;
            if run > longest {
                longest = run;
                center = Some(cut - run / 2);
            }
        }
    }
    center
}

/// 优先选完整的未保护宽静带；整页没有主切点或宽静带时，才使用窄静带内部的安全切点。
#[allow(clippy::too_many_arguments)]
fn soft_split_in_tall_block(
    rgb: &[u8],
    width: usize,
    a: usize,
    b: usize,
    target: usize,
    (protected, tight_protected): (&[[usize; 2]], &[[usize; 2]]),
    remaining_pixels: &mut usize,
    capacity: usize,
    soft: &mut BTreeMap<usize, [usize; 2]>,
) -> Result<(), String> {
    let margin = (target / 3).max(64);
    let start = a.saturating_add(margin);
    let end = b.saturating_sub(margin);
    if start >= end {
        return Ok(());
    }
    let min_height = (width / 100).clamp(8, 24);
    let pixels = rgb.as_chunks::<3>().0;
    let mut band = None;
    // 高块两侧都不足正常页高下限时，已有主候选只能产生短页，规划器会保留整页。
    let lower = (target * 3 / 5).max(1);
    let first = tight_protected.partition_point(|span| span[1] <= start);
    let fully_protected = tight_protected
        .get(first)
        .is_some_and(|span| span[0] <= start && end <= span[1]);
    let mut allow_tight = a < lower && pixels.len() / width - b < lower && !fully_protected;
    let mut pixel_band = None;
    let mut tight = Vec::new();
    let proof_height = (width / 12).clamp(48, 128);
    let mut rule_mask = vec![VerticalEdge::Content; width];
    let mut proof_block = None;
    let mut has_rules = false;
    let mut p = protected.partition_point(|span| span[1] <= start);
    for y in start..=end {
        while p < protected.len() && protected[p][1] <= y {
            p += 1;
        }
        let unprotected_row = protected.get(p).is_none_or(|span| span[0] > y);
        let mut quiet = None;
        if y < end && (unprotected_row || allow_tight) {
            let block = start + (y - start) / proof_height * proof_height;
            if proof_block != Some(block) {
                let rows = block.saturating_sub(proof_height / 2).max(1)
                    ..(block + proof_height + proof_height / 2).min(b);
                stationary_vertical_rules(pixels, width, rows, &mut rule_mask, remaining_pixels)?;
                has_rules = rule_mask.contains(&VerticalEdge::Rule);
                proof_block = Some(block);
            }
            *remaining_pixels = remaining_pixels
                .checked_sub(width)
                .ok_or("resource_limit: soft boundary pixel budget exceeded")?;
            let i = y * width;
            quiet = quiet_interior_row(
                &pixels[i..i + width],
                &pixels[i - width..i - width + width],
                &rule_mask,
            );
        }
        if allow_tight {
            if let Some((_, dy)) = quiet.filter(|&(dx, dy)| {
                if has_rules {
                    dx <= 4 && dy <= 4
                } else {
                    dx == 0
                }
            }) {
                let (top, stable) = pixel_band.get_or_insert((y, true));
                if !has_rules {
                    *stable &= dy == 0;
                } else if *stable && y != *top {
                    // 带框纸面的重采样允许微小波动；对照首行，避免缓慢渐变累积成可切的窄带。
                    *remaining_pixels = remaining_pixels
                        .checked_sub(width)
                        .ok_or("resource_limit: soft boundary pixel budget exceeded")?;
                    let row = &pixels[y * width..(y + 1) * width];
                    let top_row = &pixels[*top * width..(*top + 1) * width];
                    *stable = row
                        .iter()
                        .zip(top_row)
                        .zip(&rule_mask)
                        .all(|((p, q), edge)| *edge == VerticalEdge::Rule || contrast(p, q) <= 4);
                }
            } else if let Some((top, true)) = pixel_band.take()
                && y - top >= 3
                && tight.len() <= capacity
                && let Some(cut) = tight_band_cut(top, y, tight_protected)
            {
                tight.push((cut, [top, y]));
            }
        }
        if quiet.is_some() && unprotected_row {
            band.get_or_insert(y);
            continue;
        }
        if let Some(top) = band.take()
            && y - top >= min_height
        {
            allow_tight = false;
            let center = top + (y - top) / 2;
            soft.insert(center, [top, y]);
            if soft.len() > capacity {
                return Err("resource_limit: candidate budget exceeded".into());
            }
            if y - top >= target {
                let step = (target / 8).max(1);
                let first = (top + min_height / 2).div_ceil(step) * step;
                for cut in (first..=y - min_height / 2).step_by(step) {
                    soft.insert(cut, [top, y]);
                    if soft.len() > capacity {
                        return Err("resource_limit: candidate budget exceeded".into());
                    }
                }
            }
        }
    }
    if allow_tight {
        if tight.len() > capacity {
            return Err("resource_limit: candidate budget exceeded".into());
        }
        soft.extend(tight);
    }
    Ok(())
}

/// 还原前驱链，只在确定性同分裁决与最终输出时分配路径。
fn path_to(states: &[Option<State>], candidates: &[Candidate], mut index: usize) -> Vec<usize> {
    let mut result = vec![candidates[index].y];
    while index != 0 {
        index = states[index]
            .as_ref()
            .expect("reachable predecessor")
            .previous;
        result.push(candidates[index].y);
    }
    result.reverse();
    result
}

/// 以固定点计算页高偏差；切点风险在进入图前排除，不参与可被抵消的费用。
fn page_cost(length: usize, target: usize, upper: usize, penalty: u64) -> Result<u128, String> {
    let delta = length.abs_diff(target) as u128;
    let target = target as u128;
    let comfortable = (target * 7 / 10).max(1)..=(target * 7 / 5).min(upper as u128);
    let (weight, surcharge) = if comfortable.contains(&(length as u128)) {
        (6_000, 0)
    } else {
        (12_000, 1_200)
    };
    let numerator = (delta * delta)
        .checked_mul(weight)
        .ok_or("page cost overflow")?;
    Ok(numerator / (target * target) + surcharge + penalty as u128 + 200)
}

/// 原生禁区可能覆盖完全被遮住的对象。仅在原像素逐点同色的首尾去掉其前景证据，禁切边界仍保留。
fn visible_protected_ranges(
    rgb: &[u8],
    width: usize,
    mut ranges: Vec<[usize; 2]>,
) -> Vec<[usize; 2]> {
    if ranges.is_empty() {
        return ranges;
    }
    let pixels = rgb.as_chunks::<3>().0;
    let rows = pixels.chunks_exact(width);
    let height = rows.len();
    let leading = rows
        .clone()
        .take_while(|row| row.iter().all(|p| p == &pixels[0]))
        .count();
    let trailing = rows
        .rev()
        .take_while(|row| row.iter().all(|p| p == pixels.last().unwrap()))
        .count();
    ranges.retain_mut(|span| {
        span[0] = span[0].max(leading);
        span[1] = span[1].min(height - trailing);
        span[0] < span[1]
    });
    ranges
}

/// 判断半开切片内是否完全没有前景或原生保护行。
fn slice_is_empty(content_spans: &[[usize; 2]], a: usize, b: usize) -> bool {
    let first = content_spans.partition_point(|span| span[1] <= a);
    content_spans.get(first).is_none_or(|span| span[0] >= b)
}

/// 先最小化空页数，再比较超高页、短页和普通页高偏差。
fn solve(
    candidates: &[Candidate],
    content_spans: &[[usize; 2]],
    target: usize,
    upper: usize,
    allow_exceptions: bool,
    edges: &mut usize,
    max_edges: usize,
) -> Result<Option<Vec<usize>>, String> {
    let lower = (target * 3 / 5).max(1).min(upper);
    let mut states: Vec<Option<State>> = vec![None; candidates.len()];
    states[0] = Some(State {
        empty: 0,
        tall: 0,
        short: 0,
        cost: 0,
        pages: 0,
        previous: 0,
    });
    let wide_gaps: Vec<_> = candidates
        .windows(2)
        .enumerate()
        .filter_map(|(g, pair)| (pair[1].y - pair[0].y > upper).then_some(g))
        .collect();
    for index in 1..candidates.len() {
        let y = candidates[index].y;
        let first = candidates[..index].partition_point(|item| item.y < y.saturating_sub(upper));
        let mut tall_predecessors = 0..0;
        if allow_exceptions {
            let crossed = wide_gaps.partition_point(|&g| g < index);
            if let Some(&gap) = wide_gaps[..crossed].last()
                && y - candidates[gap + 1].y < lower
            {
                // 两端吸收距离严格小于 lower，因此前驱范围不可能再跨过另一处宽间隙。
                let start =
                    candidates[..gap].partition_point(|item| candidates[gap].y - item.y >= lower);
                tall_predecessors = start..gap + 1;
            }
        }
        for previous in tall_predecessors.chain(first..index) {
            *edges = edges.checked_add(1).ok_or("search budget overflow")?;
            if *edges > max_edges {
                return Err("resource_limit: search edge budget exceeded".into());
            }
            let length = y - candidates[previous].y;
            if !allow_exceptions && length < lower {
                continue;
            }
            let Some(before) = states[previous].as_ref() else {
                continue;
            };
            let next = State {
                empty: before.empty
                    + usize::from(slice_is_empty(content_spans, candidates[previous].y, y)),
                tall: before.tall + usize::from(length > upper),
                short: before.short + usize::from(length < lower),
                cost: before
                    .cost
                    .checked_add(page_cost(length, target, upper, candidates[index].penalty)?)
                    .ok_or("page cost overflow")?,
                pages: before.pages + 1,
                previous,
            };
            let better = match states[index].as_ref() {
                None => true,
                Some(old) => {
                    let a = (next.empty, next.tall, next.short, next.cost, next.pages);
                    let b = (old.empty, old.tall, old.short, old.cost, old.pages);
                    a < b
                        || (a == b
                            && path_to(&states, candidates, previous)
                                < path_to(&states, candidates, old.previous))
                }
            };
            if better {
                states[index] = Some(next);
            }
        }
    }
    Ok(states
        .last()
        .and_then(|value| value.as_ref())
        .map(|_| path_to(&states, candidates, candidates.len() - 1)))
}

/// 从规范 RGB 一次完成分析、候选复核和确定性规划，仅返回小型几何与诊断摘要。
#[allow(clippy::too_many_arguments)]
pub fn plan_rgb(
    rgb: &[u8],
    width: usize,
    height: usize,
    target_ratio: f64,
    max_analysis_pixels: usize,
    max_candidates: usize,
    max_search_edges: usize,
    max_pages: usize,
) -> Result<PartitionPlan, String> {
    plan_rgb_protected(
        rgb,
        width,
        height,
        target_ratio,
        max_analysis_pixels,
        max_candidates,
        max_search_edges,
        max_pages,
        &[],
        Some(3400),
    )
}

/// 排序并合并重叠禁区，保留只共用端点的两个原生区间之间的边界。
fn merge_ranges(mut ranges: Vec<[usize; 2]>) -> Vec<[usize; 2]> {
    ranges.sort_unstable();
    let mut merged: Vec<[usize; 2]> = Vec::new();
    for [a, b] in ranges {
        if let Some(last) = merged.last_mut().filter(|last| a < last[1]) {
            last[1] = last[1].max(b);
        } else {
            merged.push([a, b]);
        }
    }
    merged
}

/// 将原生 PDF 的文字、插图及标题关联区间作为硬约束；空约束保持图片规划结果不变。
#[allow(clippy::too_many_arguments)]
pub fn plan_rgb_protected(
    rgb: &[u8],
    width: usize,
    height: usize,
    target_ratio: f64,
    max_analysis_pixels: usize,
    max_candidates: usize,
    max_search_edges: usize,
    max_pages: usize,
    protected_ranges: &[[usize; 2]],
    max_page_height: Option<usize>,
) -> Result<PartitionPlan, String> {
    plan_rgb_with_guards(
        rgb,
        width,
        height,
        target_ratio,
        max_analysis_pixels,
        max_candidates,
        max_search_edges,
        max_pages,
        protected_ranges,
        max_page_height,
        (&[], &[]),
    )
}

/// 在共同硬禁区上分别叠加常规字符护边和窄行隙的整图保护，只分析一次像素。
#[allow(clippy::too_many_arguments)]
pub fn plan_rgb_with_guards(
    rgb: &[u8],
    width: usize,
    height: usize,
    target_ratio: f64,
    max_analysis_pixels: usize,
    max_candidates: usize,
    max_search_edges: usize,
    max_pages: usize,
    protected_ranges: &[[usize; 2]],
    max_page_height: Option<usize>,
    (primary_guards, tight_guards): (&[[usize; 2]], &[[usize; 2]]),
) -> Result<PartitionPlan, String> {
    // PDF 的缩小规划网格可能将合法的输出页高换算为不足 64 像素。
    if max_page_height == Some(0) {
        return Err("invalid max_page_height".into());
    }
    for ranges in [protected_ranges, primary_guards, tight_guards] {
        if ranges.len() > 100_000 {
            return Err("resource_limit: native protection budget exceeded".into());
        }
        if ranges.iter().any(|&[a, b]| a >= b || b > height) {
            return Err("invalid native protection range".into());
        }
    }
    let merged = merge_ranges([protected_ranges, primary_guards].concat());
    let expected = width
        .checked_mul(height)
        .and_then(|value| value.checked_mul(3))
        .ok_or("source dimensions overflow")?;
    if width == 0
        || height == 0
        || rgb.len() != expected
        || !target_ratio.is_finite()
        || target_ratio < 1.0
        || max_candidates < 2
        || max_search_edges == 0
        || max_pages == 0
    {
        return Err("invalid image partition input".into());
    }
    let target_float = width as f64 * target_ratio;
    if target_float > usize::MAX as f64 / 4.0 {
        return Err("target height overflow".into());
    }
    let raw_target = target_float.round().max(1.0) as usize;
    let upper_cap = max_page_height.unwrap_or(usize::MAX);
    let upper = (raw_target * 3 / 2).min(upper_cap).max(1);
    let target = if raw_target * 3 / 2 > upper_cap {
        raw_target.min(((upper as u128 * 5 / 6) as usize).max(1))
    } else {
        raw_target
    };
    let lower = (target * 3 / 5).max(1).min(upper);
    let (analysis, aw, ah, divisor) = analysis_image(rgb, width, height, max_analysis_pixels)?;
    let mut scanner = RunComponents::new(aw, max_analysis_pixels.max(1), 250_000)?;
    visit_foreground_rows(&analysis, aw, ah, (aw / 32).clamp(4, 24), 8, |_, row| {
        scanner.push(row)
    })?;
    let components = scanner.finish();
    let count = components.len();
    let mut ordered: Vec<&Component> = components.iter().collect();
    ordered.sort_by_key(|item| std::cmp::Reverse((item.x1 - item.x0) * (item.y1 - item.y0)));
    let largest_components = ordered
        .iter()
        .take(64)
        .map(|item| {
            [
                item.x0 * divisor,
                item.y0 * divisor,
                (item.x1 * divisor).min(width),
                (item.y1 * divisor).min(height),
                item.pixels,
            ]
        })
        .collect();
    let decorations: Vec<Component> = components
        .iter()
        .filter(|item| decoration(item, aw, ah))
        .cloned()
        .collect();
    let backgrounds = super::pictures::backgrounds(&analysis, aw, ah);
    let pictures = super::pictures::picture_regions(
        &analysis,
        aw,
        ah,
        &components,
        max_analysis_pixels.max(1),
        &backgrounds,
    )?;
    let picture_regions = pictures
        .iter()
        .map(|item| {
            [
                item.x0 * divisor,
                item.y0 * divisor,
                (item.x1 * divisor).min(width),
                (item.y1 * divisor).min(height),
            ]
        })
        .collect();
    let canvas_color = backgrounds[0];
    let mut rejected_panel_rows = Vec::new();
    let bands = free_bands(&components, &pictures, aw, ah, |y| {
        // 缩略图完全同色只是快速筛选；原图也必须逐像素完全等于主背景，保留浅色细线。
        let analysis_row = &analysis[y * aw * 3..(y + 1) * aw * 3];
        if !analysis_row
            .as_chunks::<3>()
            .0
            .iter()
            .all(|pixel| *pixel == canvas_color)
        {
            return false;
        }
        if !between_painted_panels(&analysis, aw, ah, y, (aw / 32).clamp(4, 24), &canvas_color) {
            return false;
        }
        let first = y * divisor;
        let last = (first + divisor).min(height);
        let exact = rgb[first * width * 3..last * width * 3]
            .as_chunks::<3>()
            .0
            .iter()
            .all(|pixel| *pixel == canvas_color);
        if !exact {
            // 原图已否决的面板间隙不能在后续安静带扫描中再次放行。
            rejected_panel_rows.push([first, last]);
        }
        exact
    });
    let heading_relations: Vec<[usize; 2]> = super::headings::heading_relations(
        &analysis,
        components.iter().filter(|item| !decoration(item, aw, ah)),
        &bands,
        aw,
        ah,
        &canvas_color,
    )
    .into_iter()
    .map(|[start, end]| [start * divisor, (end * divisor).min(height)])
    .collect();
    let mut candidates = if count == 0 {
        vec![
            Candidate { y: 0, penalty: 0 },
            Candidate {
                y: height,
                penalty: 0,
            },
        ]
    } else {
        candidates_from_bands(&bands, divisor, width, height, target, max_candidates)?
    };
    let before = candidates.len();
    candidates.retain(|item| {
        item.y == 0
            || item.y == height
            || original_boundary_is_clear(rgb, width, height, item.y, divisor, &decorations)
    });
    let mut rejected = before - candidates.len();
    let content: Vec<_> = components
        .iter()
        .filter(|item| !decoration(item, aw, ah))
        .collect();
    let mut table_boundaries = super::tables::table_boundaries(
        &analysis,
        aw,
        ah,
        &content,
        &pictures,
        rgb,
        width,
        height,
        divisor,
        target,
        max_analysis_pixels,
    )?;
    add_table_candidates(&mut candidates, &table_boundaries);
    let before_protection = candidates.len();
    candidates.retain(|item| {
        if item.y == 0 || item.y == height {
            return true;
        }
        let index = merged.partition_point(|span| span[1] <= item.y);
        !merged
            .get(index)
            .is_some_and(|span| span[0] < item.y && item.y < span[1])
    });
    rejected += before_protection - candidates.len();
    if candidates.len() > max_candidates {
        return Err("resource_limit: candidate budget exceeded".into());
    }
    let mut soft_candidates = BTreeMap::new();
    if count != 0 {
        // 各间隙不相交；累计原图访问量受分析预算约束，候选数仍共用同一上限。
        let mut common = rejected_panel_rows;
        // 已确认的插图整体保护，平坦天空等低纹理区域也属于插图。
        common.extend(
            pictures
                .iter()
                .map(|item| [item.y0 * divisor, (item.y1 * divisor).min(height)]),
        );
        let tight_protected =
            merge_ranges([common.as_slice(), protected_ranges, tight_guards].concat());
        common.extend_from_slice(&merged);
        let protected = merge_ranges(common);
        let threshold = upper.max((2 * target).min(upper_cap));
        let mut remaining_pixels = max_analysis_pixels.saturating_mul(32);
        let mut extra = Vec::new();
        for pair in candidates.windows(2) {
            let (a, b) = (pair[0].y, pair[1].y);
            if b - a > threshold {
                super::tables::tall_table_row_boundaries(
                    rgb,
                    width,
                    a..b,
                    aw,
                    divisor,
                    &content,
                    &protected,
                    &mut remaining_pixels,
                    max_candidates - candidates.len(),
                    &mut extra,
                )?;
            }
        }
        add_table_candidates(&mut candidates, &extra);
        table_boundaries.extend(extra);
        table_boundaries.sort_unstable();
        table_boundaries.dedup();
        for pair in candidates.windows(2) {
            let (a, b) = (pair[0].y, pair[1].y);
            if b - a > threshold {
                soft_split_in_tall_block(
                    rgb,
                    width,
                    a,
                    b,
                    target,
                    (&protected, &tight_protected),
                    &mut remaining_pixels,
                    max_candidates - candidates.len(),
                    &mut soft_candidates,
                )?;
            }
        }
    }
    candidates.extend(
        soft_candidates
            .keys()
            .map(|&y| Candidate { y, penalty: 1_500 }),
    );
    candidates.sort_unstable_by_key(|candidate| candidate.y);
    for candidate in &mut candidates {
        let index = heading_relations.partition_point(|span| span[1] <= candidate.y);
        if heading_relations
            .get(index)
            .is_some_and(|span| span[0] < candidate.y && candidate.y < span[1])
        {
            // 只增加有限的关系费用；像素安全性和短页/超高页优先级仍由原规则决定。
            candidate.penalty += 800;
        }
    }
    let content_spans = merge_ranges(
        content
            .iter()
            .map(|item| [item.y0 * divisor, (item.y1 * divisor).min(height)])
            .chain(visible_protected_ranges(rgb, width, merged))
            .collect(),
    );
    let mut edges = 0;
    let cuts = if count == 0 {
        vec![0, height]
    } else {
        let normal = solve(
            &candidates,
            &content_spans,
            target,
            upper,
            false,
            &mut edges,
            max_search_edges,
        )?;
        let empty_pages = |cuts: &[usize]| {
            cuts.windows(2)
                .filter(|pair| slice_is_empty(&content_spans, pair[0], pair[1]))
                .count()
        };
        match normal {
            Some(cuts) if empty_pages(&cuts) == 0 => cuts,
            normal => {
                // 纯色首尾内的候选会遮住可跨越的超高间隙；放宽页高时把首尾留白并入正文。
                let relaxed: Vec<_> = candidates
                    .iter()
                    .filter(|item| {
                        item.y == 0
                            || item.y == height
                            || (!slice_is_empty(&content_spans, 0, item.y)
                                && !slice_is_empty(&content_spans, item.y, height))
                    })
                    .cloned()
                    .collect();
                let cuts = solve(
                    &relaxed,
                    &content_spans,
                    target,
                    upper,
                    true,
                    &mut edges,
                    max_search_edges,
                )?
                .ok_or("safe candidate graph is disconnected")?;
                match normal {
                    Some(original) if empty_pages(&cuts) >= empty_pages(&original) => original,
                    _ => cuts,
                }
            }
        }
    };
    if cuts.len() - 1 > max_pages {
        return Err("resource_limit: output page budget exceeded".into());
    }
    let tall_regions = cuts
        .windows(2)
        .filter(|pair| pair[1] - pair[0] > upper)
        .map(|pair| [pair[0], pair[1]])
        .collect();
    let short_regions = cuts
        .windows(2)
        .filter(|pair| pair[1] - pair[0] < lower)
        .map(|pair| [pair[0], pair[1]])
        .collect();
    let table_boundaries = table_boundaries
        .into_iter()
        .filter(|span| cuts.binary_search(&span[0]).is_ok())
        .collect();
    let soft_boundaries = cuts
        .iter()
        .filter_map(|y| soft_candidates.get(y).copied())
        .collect();
    Ok(PartitionPlan {
        soft_boundaries,
        cuts,
        tall_regions,
        short_regions,
        analysis_size: [aw, ah],
        component_count: count,
        candidate_count: candidates.len(),
        rejected_count: rejected,
        evaluated_edges: edges,
        largest_components,
        picture_regions,
        heading_relations,
        table_boundaries,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造两个有纹理的独立彩色面板，窄画布间隔在旧局部前景中会成为伪连接。
    fn separated_color_panels(dark: bool, faint_bridge: bool) -> Vec<u8> {
        let background = if dark { 0 } else { 255 };
        let mut rgb = vec![background; 240 * 720 * 3];
        for (top, bottom) in [(90, 358), (364, 632)] {
            for y in top..bottom {
                for x in 40..200 {
                    let value = if (x + y * 2) % 37 < 9 {
                        [background; 3]
                    } else {
                        [24, 110, 180]
                    };
                    rgb[(y * 240 + x) * 3..(y * 240 + x) * 3 + 3].copy_from_slice(&value);
                }
            }
        }
        if faint_bridge {
            for y in 350..372 {
                rgb[(y * 240 + 30) * 3..(y * 240 + 30) * 3 + 3].fill(if dark { 1 } else { 254 });
            }
        }
        rgb
    }

    #[test]
    /// 横线与原有候选共用顶边和预算，插入后软切扫描看到的是分开的两个间隙。
    fn table_rules_subdivide_existing_gaps_at_minimum_penalty() {
        let mut points = candidates(&[0, 20, 40, 100]);
        points[2].penalty = 1500;
        add_table_candidates(&mut points, &[[20, 22], [40, 42], [70, 72], [70, 72]]);
        assert_eq!(
            points.iter().map(|p| (p.y, p.penalty)).collect::<Vec<_>>(),
            [(0, 0), (20, 0), (40, 500), (70, 500), (100, 0)]
        );
    }

    #[test]
    /// 纯色封面后才出现首行，首尾两种方向都不能把长留白单独切为一页。
    fn tall_solid_margin_stays_with_content() {
        let (width, height) = (600, 4500);
        for reverse in [false, true] {
            let mut rgb = [30, 120, 60].repeat(width * height);
            for start in (1100..height - 12).step_by(80) {
                for row in start..start + 12 {
                    let y = if reverse { height - row - 1 } else { row };
                    rgb[(y * width + 40) * 3..(y * width + 350) * 3].fill(240);
                }
            }
            // 第一段禁区代表被色块遮住的对象，第二段把封面标题保护到正常页高上界之外。
            let ranges = if reverse {
                [[height - 900, height], [height - 1400, height - 1100]]
            } else {
                [[0, 900], [1100, 1400]]
            };
            let plan = plan_rgb_protected(
                &rgb, width, height, 1.4, 4_000_000, 20_000, 2_000_000, 100, &ranges, None,
            )
            .unwrap();
            assert!(plan.cuts.len() >= 3);
            let margin_page = if reverse {
                height - plan.cuts[plan.cuts.len() - 2]
            } else {
                plan.cuts[1]
            };
            assert!(margin_page >= 1400, "{:?}", plan.cuts);
        }
    }

    #[test]
    /// 纯色长图没有前景时保留为完整一页。
    fn blank_solid_page_stays_whole() {
        let rgb = [30, 120, 60].repeat(160 * 1800);
        let plan = plan_rgb(&rgb, 160, 1800, 1.4, 300_000, 2000, 20_000, 100).unwrap();
        assert_eq!(plan.component_count, 0);
        assert_eq!(plan.cuts, [0, 1800]);
    }

    #[test]
    /// 单个短标记上下的大段空白应随正文保留，不能单独生成空白页。
    fn single_mark_keeps_both_margins_on_one_page() {
        let (w, h) = (200, 2000);
        let mut rgb = vec![255; w * h * 3];
        for y in 994..1006 {
            rgb[(y * w + 40) * 3..(y * w + 160) * 3].fill(0);
        }
        let plan = plan_rgb(&rgb, w, h, 1.4, w * h, 2000, 100_000, 100).unwrap();
        assert_eq!(plan.cuts, [0, h]);
    }

    #[test]
    /// 检查零尺寸、乘积溢出及长度不符时，降采样入口在读取像素前返回错误。
    fn analysis_validates_source_geometry() {
        for (w, h, bytes) in [
            (0, 2, 0),
            (2, 0, 0),
            (usize::MAX, 2, 0),
            (2, 2, 11),
            (2, 2, 13),
        ] {
            assert!(analysis_image(&vec![0; bytes], w, h, 100).is_err());
        }
    }

    #[test]
    /// 密集均衡网格必须在插入超额点时退出；重合的端点与网格点只计一次。
    fn grid_enforces_unique_candidate_budget() {
        assert!(
            candidates_from_bands(&[[0, 128]], 1, 64, 128, 8, 8)
                .unwrap_err()
                .contains("candidate budget")
        );
        // 三个固定位置刚好用完额度；首个新网格点立即拒绝，不能继续走到坐标上界。
        let h = usize::MAX;
        assert!(
            candidates_from_bands(&[[h - 20, h]], 1, 64, h, 32, 5)
                .unwrap_err()
                .contains("candidate budget")
        );
        let points = candidates_from_bands(&[[0, 128]], 1, 64, 128, 8, 129).unwrap();
        assert_eq!(points.len(), 129);
    }

    #[test]
    /// 左右外侧百分之四内的数字不能被平分，成对的竖框仍允许在数字上下分页。
    fn soft_bands_protect_digits_at_both_margins() {
        let (width, height) = (400, 1000);
        for left in [6, width - 12] {
            let mut rgb = vec![255; width * height * 3];
            for y in 0..height {
                for x in [2, width - 3] {
                    rgb[(y * width + x) * 3..(y * width + x + 1) * 3].fill(80);
                }
            }
            for y in 492..509 {
                for x in left..left + 6 {
                    if x == left || x == left + 5 || [492, 500, 508].contains(&y) {
                        rgb[(y * width + x) * 3..(y * width + x + 1) * 3].fill(20);
                    }
                }
            }
            let mut soft = BTreeMap::new();
            soft_split_in_tall_block(
                &rgb,
                width,
                0,
                height,
                220,
                (&[], &[]),
                &mut 1_000_000,
                200,
                &mut soft,
            )
            .unwrap();
            assert!(soft.keys().any(|&y| y < 492) && soft.keys().any(|&y| y >= 509));
            assert!(soft.values().all(|&[a, b]| b <= 492 || a >= 509));
        }
    }

    #[test]
    /// 真正的整行画布间隔应能分页，不能被邻近彩色面板的局部阈值伪前景吞掉。
    fn retains_exact_canvas_separator_between_color_panels() {
        for dark in [false, true] {
            let rgb = separated_color_panels(dark, false);
            let plan = plan_rgb(&rgb, 240, 720, 2f64.sqrt(), 200_000, 2000, 100_000, 100).unwrap();
            assert!(
                plan.cuts.iter().any(|&y| (358..=364).contains(&y)),
                "dark={dark}, cuts={:?}",
                plan.cuts
            );
            assert!(plan.tall_regions.is_empty());
            assert!(plan.short_regions.is_empty());
            assert!(
                plan.cuts
                    .windows(2)
                    .all(|p| (271..=408).contains(&(p[1] - p[0])))
            );
        }
    }

    #[test]
    /// 一档色差的细竖线仍是源像素证据，不能把接近背景的间隔当作精确空白强切。
    fn does_not_override_faint_ink_with_uniform_background_claim() {
        for dark in [false, true] {
            let rgb = separated_color_panels(dark, true);
            let plan = plan_rgb(&rgb, 240, 720, 2f64.sqrt(), 200_000, 2000, 100_000, 100).unwrap();
            assert!(plan.cuts.iter().all(|&y| !(350..372).contains(&y)));
        }
    }

    #[test]
    /// 缩略图会把一档色差的稀疏细竖线舍入为背景，恢复空隙前必须回查原RGB。
    fn exact_canvas_check_retains_faint_source_ink_after_downsampling() {
        for dark in [false, true] {
            let small = separated_color_panels(dark, false);
            let mut rgb = vec![0; 960 * 2880 * 3];
            for y in 0..2880 {
                for x in 0..960 {
                    let original = ((y / 4) * 240 + x / 4) * 3;
                    rgb[(y * 960 + x) * 3..(y * 960 + x) * 3 + 3]
                        .copy_from_slice(&small[original..original + 3]);
                }
            }
            for y in (1400..1488).step_by(2) {
                rgb[(y * 960 + 120) * 3..(y * 960 + 120) * 3 + 3].fill(if dark { 1 } else { 254 });
            }
            let (analysis, aw, _, divisor) = analysis_image(&rgb, 960, 2880, 8_000_000).unwrap();
            assert_eq!(divisor, 2);
            let expected = if dark { 0 } else { 255 };
            assert!(
                analysis[720 * aw * 3..721 * aw * 3]
                    .iter()
                    .all(|&v| v == expected)
            );
            let plan =
                plan_rgb(&rgb, 960, 2880, 2f64.sqrt(), 8_000_000, 2000, 100_000, 100).unwrap();
            assert!(plan.cuts.iter().all(|&y| !(1400..1488).contains(&y)));
        }
    }

    #[test]
    /// 已确认图片内部即使存在完全背景色的横带，也不能被候选精化越权释放。
    fn uniform_canvas_rows_do_not_override_picture_protection() {
        let picture = Component {
            x0: 20,
            y0: 90,
            x1: 220,
            y1: 632,
            pixels: 100_000,
        };
        let bands = free_bands(&[], &[picture], 240, 720, |_| true);
        assert_eq!(bands, vec![[0, 90], [632, 720]]);
    }

    #[test]
    /// 即使更远处有彩色面板，背景带紧邻的是标题和正文笔画时也不能按面板间隔恢复。
    fn panel_separator_evidence_rejects_nearest_sparse_text_rows() {
        let mut rgb = separated_color_panels(false, false);
        for y in [356, 357, 364, 365] {
            rgb[y * 240 * 3..(y + 1) * 240 * 3].fill(255);
            for x in 40..200 {
                if x % 12 < 4 {
                    rgb[(y * 240 + x) * 3..(y * 240 + x) * 3 + 3].fill(0);
                }
            }
        }
        assert!(!between_painted_panels(&rgb, 240, 720, 360, 7, &[255; 3]));
    }

    /// 构造已通过外部安全审阅的候选，测试只针对规划最优性而非像素识别。
    fn candidates(ys: &[usize]) -> Vec<Candidate> {
        ys.iter().map(|&y| Candidate { y, penalty: 0 }).collect()
    }

    #[test]
    /// 平滑渐变和不同列的孤立浅色噪点可以通过，强噪点、聚集或重复边缘仍有区分。
    fn verifies_gradient_and_isolated_noise_at_source_resolution() {
        let (width, height) = (400, 10);
        let mut rgb = vec![0; width * height * 3];
        for (i, pixel) in rgb.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            pixel.fill(100 + (i % width / 4) as u8);
        }
        assert!(original_boundary_is_clear(&rgb, width, height, 5, 1, &[]));
        for (y, x) in [(3, 22), (3, 202), (4, 82), (4, 334)] {
            let pixel = (width * y + x) * 3;
            rgb[pixel..pixel + 3].fill(115 + (x / 4) as u8);
        }
        assert!(original_boundary_is_clear(&rgb, width, height, 5, 1, &[]));
        let pixel = (width * 5 + 22) * 3;
        rgb[pixel..pixel + 3].fill(121);
        assert!(!original_boundary_is_clear(&rgb, width, height, 5, 1, &[]));
        rgb.fill(200);
        for x in [80, 90] {
            rgb[(width * 5 + x) * 3..(width * 5 + x + 1) * 3].fill(184);
        }
        assert!(!original_boundary_is_clear(&rgb, width, height, 5, 1, &[]));
    }

    #[test]
    /// 宽页的边缘数容差也不可放过二像素宽、连续三行、色差仅十五的浅字。
    fn rejects_single_faint_glyph_and_vertical_stroke() {
        for stroke_width in [1, 2] {
            let mut rgb = vec![255; 1200 * 8 * 3];
            for y in 2..5 {
                rgb[(1200 * y + 211) * 3..(1200 * y + 211 + stroke_width) * 3].fill(240);
            }
            assert!(!original_boundary_is_clear(&rgb, 1200, 8, 4, 1, &[]));
        }
    }

    #[test]
    /// 侧栏只忽略稳定框线；紧邻框线且仅三行高的浅色字形不能豁免。
    fn paired_side_frames_do_not_hide_transient_margin_ink() {
        let width = 400;
        let mut pixels = vec![[255; 3]; width * 160];
        for y in 0..160 {
            for x in [35, 365] {
                pixels[y * width + x] = [90; 3];
            }
        }
        for y in 72..75 {
            pixels[y * width + 42..y * width + 44].fill([240; 3]);
        }
        let mut mask = vec![VerticalEdge::Content; width];
        stationary_vertical_rules(&pixels, width, 20..130, &mut mask, &mut 100_000).unwrap();
        let interior = |y| &pixels[y * width..(y + 1) * width];
        assert_eq!(
            quiet_interior_row(interior(70), interior(69), &mask),
            Some((0, 0))
        );
        assert_eq!(quiet_interior_row(interior(73), interior(72), &mask), None);
    }

    #[test]
    /// 白底图上的孤立连接线应与两端标记留在同一页。
    fn single_vertical_connector_stays_intact() {
        let (w, h) = (400, 1600);
        let mut pixels = vec![[255; 3]; w * h];
        for y in 100..1500 {
            let span = if (120..1480).contains(&y) {
                199..201
            } else {
                185..215
            };
            pixels[y * w + span.start..y * w + span.end].fill([0; 3]);
        }
        let plan = plan_rgb(pixels.as_flattened(), w, h, 1.4, w * h, 2000, 100_000, 100).unwrap();
        assert_eq!(plan.cuts, [0, h]);
    }

    #[test]
    /// 一列贴边画板线旁的留白可切；同一行出现微弱笔画或边线发生变化就须保留。
    fn paper_margin_requires_an_otherwise_white_repeated_row() {
        for x in [0, 39] {
            let mut mask = [VerticalEdge::Content; 40];
            let mut row = [[255; 3]; 40];
            row[x] = [211, 212, 213];
            stationary_vertical_rules(&row.repeat(96), 40, 1..96, &mut mask, &mut 5000).unwrap();
            assert_eq!(quiet_interior_row(&row, &row, &mask), Some((0, 0)));
            assert_eq!(quiet_interior_row(&row, &[[255; 3]; 40], &mask), None);
            row[20] = [254; 3];
            assert_eq!(quiet_interior_row(&row, &row, &mask), None);
        }
    }

    #[test]
    /// 白底上宽色块的两侧虽然稳定，切点仍不能落到色块内部。
    fn solid_rectangle_stays_intact() {
        let (w, h) = (400, 2000);
        let mut pixels = vec![[255; 3]; w * h];
        for y in 200..1800 {
            pixels[y * w + 120..y * w + 280].fill([40, 120, 180]);
        }
        let plan = plan_rgb(pixels.as_flattened(), w, h, 1.4, w * h, 2000, 100_000, 100).unwrap();
        assert!(
            plan.cuts.iter().all(|&y| y <= 200 || y >= 1800),
            "{:?}",
            plan.cuts
        );
    }

    #[test]
    /// 灰底上的白色卡片应能在正文行间分页，切点两侧的行都须为空。
    fn white_card_on_gray_splits_between_lines() {
        let (w, h) = (450, 2000);
        let mut pixels = vec![[221; 3]; w * h];
        for y in 0..h {
            pixels[y * w + 22..y * w + 412].fill([255; 3]);
            if y % 40 < 12 {
                pixels[y * w + 60..y * w + 350].fill([0; 3]);
            }
        }
        let plan = plan_rgb(pixels.as_flattened(), w, h, 1.4, w * h, 2000, 100_000, 100).unwrap();
        assert!(plan.cuts.len() > 2);
        assert!(
            plan.cuts[1..plan.cuts.len() - 1]
                .iter()
                .all(|&y| y % 40 > 12)
        );
    }

    #[test]
    /// 内部两条不对称细框可跨越正文间隔，五条以上的条纹完全禁用该豁免。
    fn interior_rules_split_only_between_text_blocks() {
        let (w, h) = (400, 1000);
        for xs in [vec![112, 260], vec![35, 112, 171, 260, 315]] {
            let mut rgb = vec![255; w * h * 3];
            for y in 0..h {
                for &x in &xs {
                    rgb[(y * w + x) * 3..(y * w + x + 3) * 3].fill(30);
                }
                if y % 80 < 18 {
                    rgb[(y * w + 150) * 3..(y * w + 190) * 3].fill(0);
                }
            }
            let mut soft = BTreeMap::new();
            soft_split_in_tall_block(
                &rgb,
                w,
                0,
                h,
                220,
                (&[], &[]),
                &mut 1_000_000,
                500,
                &mut soft,
            )
            .unwrap();
            if xs.len() > 4 {
                assert!(soft.is_empty());
            } else {
                assert!(!soft.is_empty());
                assert!(soft.values().all(|&[a, b]| (a..b).all(|y| y % 80 >= 18)));
            }
        }
    }

    #[test]
    /// 带双竖框的密排行间只有四行白像素，所有切点须在静带内部且避开两行字符的松框。
    fn dense_bordered_lines_split_at_unprotected_interline_cuts() {
        let (w, h) = (400, 1680);
        let mut rgb = vec![255; w * h * 3];
        let mut protected = Vec::new();
        for y in 0..h {
            for x in [112, 260] {
                rgb[(y * w + x) * 3..(y * w + x + 1) * 3].copy_from_slice(&[220, 0, 0]);
            }
            if y % 20 < 16 {
                rgb[(y * w + 150) * 3..(y * w + 190) * 3].fill(0);
            }
            if y % 20 == 0 {
                protected.push([y.saturating_sub(1), y + 18]);
            }
        }
        let plan = plan_rgb_protected(&rgb, w, h, 1.4, w * h, 1000, 100_000, 100, &protected, None)
            .unwrap();
        assert_eq!(plan.cuts.len(), 4, "{:?}", plan.cuts);
        assert!(
            plan.cuts
                .windows(2)
                .all(|p| (p[1] - p[0]).abs_diff(560) <= 20)
        );
        for (&cut, &[top, end]) in plan.cuts[1..3].iter().zip(&plan.soft_boundaries) {
            assert_eq!((top % 20, end - top), (17, 3));
            assert!(top < cut && cut < end);
            assert!(protected.iter().all(|&[a, b]| cut <= a || cut >= b));
        }
        assert_eq!(plan.soft_boundaries.len(), 2);

        // 一旦已有主切点，其两侧的高块不能再放宽静带高度。
        let mut soft = BTreeMap::new();
        soft_split_in_tall_block(
            &rgb,
            w,
            0,
            h / 2,
            220,
            (&protected, &protected),
            &mut 1_000_000,
            500,
            &mut soft,
        )
        .unwrap();
        assert!(soft.is_empty());

        // 即使窄静带先出现，只要在整页发现一个宽静带，也应丢弃所有窄带候选。
        for y in 800..840 {
            rgb[(y * w + 150) * 3..(y * w + 190) * 3].fill(255);
        }
        soft_split_in_tall_block(
            &rgb,
            w,
            0,
            h,
            220,
            (&[], &[]),
            &mut 1_000_000,
            500,
            &mut soft,
        )
        .unwrap();
        assert_eq!(soft.len(), 1);
        assert!(soft.keys().all(|y| (800..840).contains(y)));
    }

    #[test]
    /// 竖框内逐行变化两档的渐变在整带累计超过四档，不能据此切开海报。
    fn tight_bands_with_faint_texture_keep_poster_intact() {
        let (w, h) = (400, 1680);
        let mut pixels = vec![[255; 3]; w * h];
        for (y, row) in pixels.chunks_exact_mut(w).enumerate() {
            if y % 20 < 14 {
                row[150..190].fill([30; 3]);
            } else {
                row[113..260].fill([255 - 2 * (y % 20 - 14) as u8; 3]);
            }
            for x in [112, 260] {
                row[x] = [220, 0, 0];
            }
        }
        let plan = plan_rgb(pixels.as_flattened(), w, h, 1.4, w * h, 1000, 100_000, 100).unwrap();
        assert_eq!(plan.cuts, [0, h]);
    }

    #[test]
    /// 带框正文四到五像素的行隙可容忍纸面重采样误差，切点两侧均须避开文字。
    fn tight_bordered_interline_jitter_splits_between_text_rows() {
        let (w, h) = (400, 1680);
        let mut pixels = vec![[255; 3]; w * h];
        let text_height = |y: usize| 15 + (y / 20) % 2;
        for (y, row) in pixels.chunks_exact_mut(w).enumerate() {
            for (x, p) in row[113..260].iter_mut().enumerate() {
                *p = [253 + ((x + y) % 3) as u8; 3];
            }
            row[112] = [220, 0, 0];
            row[260] = [220, 0, 0];
            if y % 20 < text_height(y) {
                row[150..190].fill([30; 3]);
            }
        }
        let plan = plan_rgb(pixels.as_flattened(), w, h, 1.4, w * h, 1000, 100_000, 100).unwrap();
        assert_eq!(plan.cuts.len(), 4);
        assert!(
            plan.cuts
                .windows(2)
                .all(|p| (p[1] - p[0]).abs_diff(560) <= 20)
        );
        assert!(plan.cuts[1..3].iter().all(|&y| y % 20 > text_height(y)));
    }

    #[test]
    /// 禁区端点可以共用，静带首尾不可切；多个安全子段中应选最长一段的中点。
    fn tight_cut_uses_only_strict_band_interior() {
        assert_eq!(
            tight_band_cut(110, 114, &[[100, 111], [112, 124]]),
            Some(111)
        );
        assert_eq!(
            tight_band_cut(110, 114, &[[100, 112], [112, 124]]),
            Some(112)
        );
        assert_eq!(tight_band_cut(110, 114, &[[110, 114]]), None);
        assert_eq!(tight_band_cut(10, 23, &[[12, 17]]), Some(19));
    }

    #[test]
    /// 两侧细框内部的连续纹理没有整行静带，海报应完整保留。
    fn continuous_bordered_poster_stays_whole() {
        let (w, h) = (400, 1680);
        let mut rgb = vec![255; w * h * 3];
        for y in 0..h {
            for x in 112..=260 {
                let color = if x == 112 || x == 260 {
                    [220, 0, 0]
                } else {
                    [40 + ((x + 2 * y) % 128) as u8, (y % 48) as u8, 90]
                };
                rgb[(y * w + x) * 3..(y * w + x + 1) * 3].copy_from_slice(&color);
            }
        }
        let plan = plan_rgb(&rgb, w, h, 1.4, w * h, 1000, 100_000, 100).unwrap();
        assert_eq!(plan.cuts, [0, h]);
        assert!(plan.soft_boundaries.is_empty());
    }

    #[test]
    /// 照片超过两倍目标高度时仍须完整保护，中间的平坦天空不能成为软切点。
    fn confirmed_picture_keeps_flat_sky_intact() {
        let (w, h) = (240, 900);
        for picture_h in [450, 840] {
            let top = (h - picture_h) / 2;
            let mut rgb = vec![255; w * h * 3];
            for y in top..top + picture_h {
                for x in 50..190 {
                    let color = if (260..400).contains(&y) || !(55..185).contains(&x) {
                        [100, 140, 180]
                    } else if (x / 9 + y / 9) % 2 == 0 {
                        [40, 80, 110]
                    } else {
                        [170, 200, 40]
                    };
                    rgb[(y * w + x) * 3..(y * w + x + 1) * 3].copy_from_slice(&color);
                }
            }
            let plan = plan_rgb(&rgb, w, h, 1.4, 300_000, 2000, 100_000, 100).unwrap();
            assert!(
                plan.picture_regions
                    .contains(&[50, top, 190, top + picture_h])
            );
            assert!(plan.cuts.iter().all(|&y| y <= top || y >= top + picture_h));
        }
    }

    #[test]
    /// 同一留白带的中心比贴边两像素的切点具有更低费用。
    fn prefers_clearance_from_band_edges() {
        let points = candidates_from_bands(&[[10, 30]], 2, 400, 100, 40, 100).unwrap();
        let penalty = |y| points.iter().find(|p| p.y == y).unwrap().penalty;
        assert_eq!(penalty(22) - penalty(40), 240);
    }

    #[test]
    /// 两个独立超高间隙之间恰好达下限的普通页不得被任一侧吞并。
    fn two_tall_gaps_preserve_neighbor_at_lower_bound() {
        let points = candidates(&[0, 100, 450, 510, 860, 960]);
        assert_eq!(
            solve(&points, &[[0, usize::MAX]], 100, 150, true, &mut 0, 1000).unwrap(),
            Some(vec![0, 100, 450, 510, 860, 960])
        );
    }

    #[test]
    /// 二级留白被原生禁区分断，扫描预算不足必须报错，不产生半成品计划。
    fn soft_bands_respect_protected_intervals_and_pixel_budget() {
        let rgb = vec![255; 160 * 1000 * 3];
        let mut soft = BTreeMap::new();
        soft_split_in_tall_block(
            &rgb,
            160,
            0,
            1000,
            220,
            (&[[230, 710]], &[[230, 710]]),
            &mut 200_000,
            100,
            &mut soft,
        )
        .unwrap();
        assert!(!soft.is_empty());
        assert!(soft.values().all(|p| p[1] <= 230 || p[0] >= 710));
        assert!(
            soft_split_in_tall_block(&rgb, 160, 0, 1000, 220, (&[], &[]), &mut 5, 100, &mut soft)
                .unwrap_err()
                .contains("resource_limit")
        );
    }

    #[test]
    /// 可调整前页时选择均衡路径，避免贪心切到最后留下很短的尾页。
    fn balances_tail_globally() {
        let points = candidates(&[0, 80, 100, 160, 200, 240]);
        let mut edges = 0;
        assert_eq!(
            solve(
                &points,
                &[[0, usize::MAX]],
                100,
                150,
                false,
                &mut edges,
                1000
            )
            .unwrap(),
            Some(vec![0, 80, 160, 240])
        );
    }

    #[test]
    /// 原 issue 的贴边扫描阴影允许一列取整差，内部内容框和高密度图像仍受保护。
    fn distinguishes_near_edge_scan_frame_from_content() {
        let frame = Component {
            x0: 2,
            y0: 2,
            x1: 396,
            y1: 11809,
            pixels: 125516,
        };
        assert!(decoration(&frame, 399, 11811));
        assert!(!decoration(
            &Component {
                x0: 30,
                x1: 370,
                ..frame.clone()
            },
            399,
            11811
        ));
        assert!(!decoration(
            &Component {
                pixels: 500000,
                ..frame
            },
            399,
            11811
        ));
    }

    #[test]
    /// 中间超高对象保留一页，两侧仍正常分页，不能退回整个原图单页。
    fn keeps_tall_object_without_discarding_other_partitions() {
        let points = candidates(&[0, 100, 200, 550, 650, 750]);
        let mut edges = 0;
        assert!(
            solve(
                &points,
                &[[0, usize::MAX]],
                100,
                150,
                false,
                &mut edges,
                1000
            )
            .unwrap()
            .is_none()
        );
        assert_eq!(
            solve(
                &points,
                &[[0, usize::MAX]],
                100,
                150,
                true,
                &mut edges,
                1000
            )
            .unwrap(),
            Some(vec![0, 100, 200, 550, 650, 750])
        );
    }

    #[test]
    /// 预算耗尽明确失败，不将尚未搜索的图误报成没有安全解。
    fn fails_at_search_budget() {
        assert!(
            solve(
                &candidates(&[0, 50, 100]),
                &[[0, 100]],
                100,
                150,
                false,
                &mut 0,
                1
            )
            .unwrap_err()
            .contains("resource_limit")
        );
    }

    #[test]
    /// 超高对象旁的多个相近安全点只能择一，不应输出十来像素高的碎片页。
    fn coalesces_short_neighbors_of_tall_regions() {
        let points = candidates(&[0, 652, 663, 674, 6694, 7567]);
        let path = solve(&points, &[[0, usize::MAX]], 1414, 2121, true, &mut 0, 1000)
            .unwrap()
            .unwrap();
        assert_eq!(path, vec![0, 6694, 7567]);
    }

    #[test]
    /// 两个超高对象之间的窄空隙只选择一个边界，不生成单独空白碎片页。
    fn distributes_gap_between_two_tall_objects() {
        let points = candidates(&[0, 100, 450, 455, 460, 810, 910]);
        assert_eq!(
            solve(&points, &[[0, usize::MAX]], 100, 150, true, &mut 0, 1000).unwrap(),
            Some(vec![0, 100, 455, 810, 910])
        );
    }

    #[test]
    /// 穷举小候选集的所有合法路径，独立对照动态规划的费用和同分顺序。
    fn matches_exhaustive_paths() {
        for mask in 0usize..128 {
            let mut ys = vec![0];
            for index in 0..7 {
                if mask & (1 << index) != 0 {
                    ys.push((index + 1) * 20);
                }
            }
            ys.push(160);
            let points = candidates(&ys);
            let mut best: Option<(u128, usize, Vec<usize>)> = None;
            for subset in 0usize..(1 << (ys.len() - 2)) {
                let mut path = vec![0];
                for (index, &coordinate) in ys.iter().enumerate().take(ys.len() - 1).skip(1) {
                    if subset & (1 << (index - 1)) != 0 {
                        path.push(coordinate);
                    }
                }
                path.push(160);
                if path
                    .windows(2)
                    .any(|pair| !(48..=120).contains(&(pair[1] - pair[0])))
                {
                    continue;
                }
                let cost = path
                    .windows(2)
                    .map(|pair| {
                        let difference = (pair[1] - pair[0]).abs_diff(80) as u128;
                        if (56..=112).contains(&(pair[1] - pair[0])) {
                            6_000 * difference * difference / 6400 + 200
                        } else {
                            12_000 * difference * difference / 6400 + 1_400
                        }
                    })
                    .sum();
                let candidate = (cost, path.len() - 1, path);
                if best.as_ref().is_none_or(|old| &candidate < old) {
                    best = Some(candidate);
                }
            }
            let actual = solve(&points, &[[0, usize::MAX]], 80, 120, false, &mut 0, 10000).unwrap();
            assert_eq!(actual, best.map(|item| item.2), "mask={mask}");
        }
    }
}
