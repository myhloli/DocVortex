//! 在尚无切点的高块中，从原图逐行认证整条横框及其上下两个单元格带。

use super::super::planning::contrast;
use super::{charge, Component};
use std::ops::Range;

type Color = [u8; 3];

struct Rule {
    rows: Range<usize>,
    sides: Range<usize>,
    color: Color,
}

impl Rule {
    /// 横框颜色和两端都须对齐，容纳轻微的边缘重采样误差。
    fn aligned(&self, other: &Self) -> bool {
        self.sides.start.abs_diff(other.sides.start) <= 4
            && self.sides.end.abs_diff(other.sides.end) <= 4
            && contrast(&self.color, &other.color) <= 12
    }
}

struct Raster<'a> {
    pixels: &'a [Color],
    components: &'a [&'a Component],
    protected: &'a [[usize; 2]],
    aw: usize,
    divisor: usize,
    width: usize,
    thickness: usize,
    guard: usize,
    anchor: usize,
}

impl Raster<'_> {
    /// 按原图坐标借用整行，不分配全图掩码。
    fn row(&self, y: usize) -> &[Color] {
        &self.pixels[y * self.width..(y + 1) * self.width]
    }

    /// 中段出现异色即退出；只沿通过初筛的细线向外找边，计入实际探测长度。
    fn horizontal(&self, y: usize, budget: &mut usize) -> Result<Option<Rule>, String> {
        let row = self.row(y);
        let w = self.width;
        let color = row[w / 2];
        let bg = row[0];
        charge(budget, 3)?;
        if contrast(&bg, &row[w - 1]) > 10 || contrast(&color, &bg) <= 12 {
            return Ok(None);
        }
        let (a, b) = (w / 4, 3 * w / 4);
        let different = |p: &Color| contrast(p, &color) > 12;
        if let Some(i) = row[a..b].iter().position(different) {
            charge(budget, i + 1)?;
            return Ok(None);
        }
        let mut left = row[..a].iter().rposition(different).map_or(0, |x| x + 1);
        let mut right = b + row[b..].iter().position(different).unwrap_or(w - b);
        charge(budget, right - left + 10)?;
        if right - left < w / 2 {
            return Ok(None);
        }
        // 两侧只吸收紧贴横线、与纸面有明显色差的至多三列过渡像素。
        let left_bg = row[left.saturating_sub(4)];
        let right_bg = row[(right + 3).min(w - 1)];
        let transition = |p: &Color, paper: &Color| {
            contrast(p, paper) > 6
                && (0..3).all(|i| {
                    (color[i].min(paper[i]).saturating_sub(4)
                        ..=color[i].max(paper[i]).saturating_add(4))
                        .contains(&p[i])
                })
        };
        for _ in 0..3 {
            if left > 0 && transition(&row[left - 1], &left_bg) {
                left -= 1;
            }
            if right < w && transition(&row[right], &right_bg) {
                right += 1;
            }
        }
        Ok((left > 0 && right < w).then_some(Rule {
            rows: y..y + 1,
            sides: left..right,
            color,
        }))
    }

    /// 禁区使用半开坐标，横线自身及用于支撑它的行带都不能穿过禁区。
    fn unprotected(&self, rows: &Range<usize>) -> bool {
        let i = self.protected.partition_point(|r| r[1] <= rows.start);
        self.protected.get(i).is_none_or(|r| r[0] >= rows.end)
    }

    /// 横线外侧的逐行净空可容纳浅色纸边，但不能越过跨行单元格的竖框或文字。
    fn clear_rule(
        &self,
        x: &Range<usize>,
        rows: Range<usize>,
        budget: &mut usize,
    ) -> Result<bool, String> {
        if rows.len() > self.thickness || !self.unprotected(&rows) {
            return Ok(false);
        }
        let base = self.row(rows.start);
        for y in rows.start - self.guard..rows.end + self.guard {
            let row = self.row(y);
            charge(budget, (x.start + self.width - x.end) * 3)?;
            for (margin, bg) in [
                (0..x.start, base[0]),
                (x.end..self.width, base[self.width - 1]),
            ] {
                let slice = &row[margin.clone()];
                if slice
                    .iter()
                    .zip(&base[margin])
                    .any(|(p, q)| contrast(p, &bg) > 10 || contrast(p, q) > 10)
                    || slice.windows(2).any(|p| contrast(&p[0], &p[1]) > 10)
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// 从行带内部取细笔画作种子，只有同一列贯穿整行带才能解释边界处的前景。
    fn columns(&self, a: &Rule, b: &Rule, budget: &mut usize) -> Result<Vec<Range<usize>>, String> {
        let band = a.rows.end..b.rows.start;
        if band.len() < self.anchor || !self.unprotected(&band) {
            return Ok(Vec::new());
        }
        let seed = self.row(band.start + self.anchor / 2);
        let reach = self.thickness + 2;
        let left = a.sides.start.min(b.sides.start).saturating_sub(3);
        let right = (a.sides.end.max(b.sides.end) + 3).min(self.width);
        let mut columns: Vec<Range<usize>> = Vec::new();
        charge(budget, (right - left) * 3)?;
        for x in left..right {
            let point = &seed[x];
            // 两侧都必须有更接近背景的邻点，避免把色块的一侧或整片阴影视作竖线。
            let refs = [x.saturating_sub(reach), (x + reach).min(self.width - 1)].map(|i| &seed[i]);
            let is_stroke = |p: &Color| {
                refs.iter().all(|bg| {
                    contrast(p, bg) > 10 && contrast(p, &a.color) < contrast(bg, &a.color)
                })
            };
            if !is_stroke(point) {
                continue;
            }
            let outer = x.abs_diff(a.sides.start) <= reach || x.abs_diff(a.sides.end) <= reach;
            // 外框和两端净空带逐行认证；内线的深部最多容忍 5% 的交点偏差。
            let mut tolerance = if outer { 0 } else { band.len() / 20 };
            let mut spans_band = true;
            for y in band.clone() {
                charge(budget, 1)?;
                if !is_stroke(&self.row(y)[x]) {
                    if tolerance == 0 || y < band.start + self.guard || y >= band.end - self.guard {
                        spans_band = false;
                        break;
                    }
                    tolerance -= 1;
                }
            }
            if spans_band {
                if let Some(run) = columns.last_mut().filter(|r| r.end == x) {
                    run.end += 1;
                } else {
                    columns.push(x..x + 1);
                }
            }
        }
        columns.retain(|r| {
            r.len() <= reach && seed[r.clone()].iter().any(|p| contrast(p, &a.color) <= 24)
        });
        Ok(columns)
    }

    /// 精化横线顶底的整行过渡像素，再逐格检查净空；仅非触线的紧邻噪声可单独跳过该切点。
    fn check_side(
        &self,
        rule: &Rule,
        above: bool,
        columns: &[Range<usize>],
        budget: &mut usize,
    ) -> Result<Side, String> {
        let y_at = |offset| {
            if above {
                rule.rows.start - 1 - offset
            } else {
                rule.rows.end + offset
            }
        };
        let reference = self.row(y_at(self.guard + 2));
        let mut fringe = 0;
        for offset in 0..self.guard + 2 {
            let y = y_at(offset);
            let row = self.row(y);
            // 距边数行的同列作参照，只有所有单元格同步向线色过渡才计入横线。
            let mut transitions = 0;
            for pair in columns.windows(2) {
                let (l, r) = (pair[0].end, pair[1].start);
                let x = l + (r - l) / 2;
                let inset = (r - l) / 4;
                charge(budget, 2)?;
                if contrast(&row[x], &reference[x]) > 12
                    && contrast(&row[x], &rule.color) < contrast(&reference[x], &rule.color)
                {
                    charge(budget, r - l)?;
                    transitions += usize::from(
                        row[l + inset..r - inset]
                            .iter()
                            .all(|p| contrast(p, &row[x]) <= 12),
                    );
                }
            }
            // 只有部分单元格出现整行过渡时，边界顶端不齐，整条线不可切。
            if offset == fringe && transitions > 0 && transitions < columns.len() - 1 {
                return Ok(Side::Unclear);
            }
            let transition = offset == fringe && fringe < 2 && transitions == columns.len() - 1;
            let tolerance = if transition { 12 } else { 4 };
            // 横线可比竖框稍宽；两者间的窄条仍属表外，不能掩盖紧贴竖框的笔画。
            if !transition {
                let left = columns[0].start.saturating_sub(1).max(rule.sides.start);
                let right = (columns.last().unwrap().end + 1).min(rule.sides.end);
                charge(budget, left - rule.sides.start + rule.sides.end - right)?;
                if row[rule.sides.start..left]
                    .iter()
                    .any(|p| contrast(p, &row[0]) > 10)
                    || row[right..rule.sides.end]
                        .iter()
                        .any(|p| contrast(p, &row[self.width - 1]) > 10)
                {
                    return Ok(Side::Unclear);
                }
            }
            for pair in columns.windows(2) {
                let (l, r) = (pair[0].end + 1, pair[1].start.saturating_sub(1));
                if l >= r {
                    return Ok(Side::Touching);
                }
                let bg = &row[l + (r - l) / 2];
                charge(budget, r - l + 4)?;
                if !transition && contrast(bg, &rule.color) <= 10 {
                    return Ok(Side::Touching);
                }
                if row[l..r].iter().any(|p| contrast(p, bg) > tolerance) {
                    return Ok(if offset == 0 && !transition {
                        Side::Touching
                    } else {
                        Side::Unclear
                    });
                }
            }
            if transition {
                fringe += 1;
            } else if offset + 1 == fringe + self.guard {
                break;
            }
        }
        Ok(Side::Clear(if above {
            rule.rows.start - fringe
        } else {
            rule.rows.end + fringe
        }))
    }
}

#[derive(Clone, Copy)]
enum Side {
    Clear(usize),
    Unclear,
    Touching,
}

/// 只有至少三个不同行带出现独立非实心字形才接受；表内跨线的大块图形会否决整组。
fn has_text(image: &Raster, rules: &[Rule], budget: &mut usize) -> Result<bool, String> {
    let (aw, divisor) = (image.aw, image.divisor);
    let first = &rules[0];
    let end = rules.last().unwrap().rows.start;
    let mut occupied = vec![false; rules.len() - 1];
    charge(
        budget,
        image
            .components
            .len()
            .saturating_mul(rules.len().ilog2() as usize + 1),
    )?;
    for item in image.components {
        let (l, r) = (item.x0 * divisor, item.x1 * divisor);
        let (top, bottom) = (item.y0 * divisor, item.y1 * divisor);
        if r <= first.sides.start || l >= first.sides.end || bottom <= first.rows.end || top >= end
        {
            continue;
        }
        let i = rules.partition_point(|rule| rule.rows.end <= top);
        let (w, h) = (item.x1 - item.x0, item.y1 - item.y0);
        if i == 0 || i >= rules.len() || bottom > rules[i].rows.start {
            // 分析像素可能同时包含横框和相邻行；贴框的大组件由原图框线检查负责。
            if (w > aw / 8 || h > aw / 12)
                && (l > first.sides.start + divisor || r + divisor < first.sides.end)
            {
                return Ok(false);
            }
            continue;
        }
        if l >= first.sides.start
            && r <= first.sides.end
            && w >= 2
            && h >= 3
            && w <= aw / 8
            && h <= aw / 12
            && item.pixels >= 3
            && item.pixels * 10 < w * h * 9
        {
            occupied[i - 1] = true;
        }
    }
    Ok(occupied.iter().filter(|&&v| v).count() >= 3)
}

/// 用相邻完整横线之间的连续外框划分表组，组内出现任何触线笔画即放弃整组。
fn verify_group(
    image: &Raster,
    rules: &[Rule],
    budget: &mut usize,
    capacity: usize,
    output: &mut Vec<[usize; 2]>,
) -> Result<(), String> {
    let mut start = 0;
    let mut clear = true;
    let mut divider = false;
    let mut previous_above = Side::Unclear;
    let mut eligible = Vec::new();
    for i in 1..=rules.len() {
        if i < rules.len() {
            let (a, b) = (&rules[i - 1], &rules[i]);
            let columns = image.columns(a, b, budget)?;
            let reach = image.thickness + 2;
            if columns.len() >= 2
                && [a, b].iter().all(|r| {
                    columns[0].start.abs_diff(r.sides.start) <= reach
                        && columns.last().unwrap().end.abs_diff(r.sides.end) <= reach
                })
            {
                divider |= columns.len() > 2;
                let below = image.check_side(a, false, &columns, budget)?;
                let above = image.check_side(b, true, &columns, budget)?;
                clear &= !matches!(below, Side::Touching) && !matches!(above, Side::Touching);
                if let (Side::Clear(top), Side::Clear(end)) = (previous_above, below) {
                    if image.clear_rule(&a.sides, top..end, budget)? {
                        eligible.push([top, end]);
                    }
                }
                previous_above = above;
                continue;
            }
        }
        let group = &rules[start..i];
        if clear && divider && group.len() >= 4 && has_text(image, group, budget)? {
            if eligible.len() > capacity - output.len() {
                return Err("resource_limit: candidate budget exceeded".into());
            }
            output.extend_from_slice(&eligible);
        }
        eligible.clear();
        previous_above = Side::Unclear;
        start = i;
        clear = true;
        divider = false;
    }
    Ok(())
}

/// 仅扫描主候选之间的超高间隙；所有线段和清晰度证据都受同一调用方的资源预算约束。
#[allow(clippy::too_many_arguments)]
pub(in super::super) fn tall_table_row_boundaries(
    rgb: &[u8],
    width: usize,
    gap: Range<usize>,
    aw: usize,
    divisor: usize,
    components: &[&Component],
    protected: &[[usize; 2]],
    budget: &mut usize,
    capacity: usize,
    output: &mut Vec<[usize; 2]>,
) -> Result<(), String> {
    let image = Raster {
        pixels: rgb.as_chunks::<3>().0,
        components,
        protected,
        aw,
        divisor,
        width,
        thickness: (width / 100).clamp(2, 8),
        guard: (width / 500).clamp(2, 6),
        anchor: (width / 60).clamp(12, 24),
    };
    let height = image.pixels.len() / width;
    let mut rules = Vec::new();
    let mut pending: Option<Rule> = None;
    let end = gap.end.min(height.saturating_sub(image.guard));
    let mut y = gap.start.max(image.guard);
    let mut p = image.protected.partition_point(|r| r[1] <= y);
    while y < end || pending.is_some() {
        while p < image.protected.len() && image.protected[p][1] <= y {
            p += 1;
        }
        let row = if y == end {
            None
        } else if p < image.protected.len() && image.protected[p][0] <= y {
            y = image.protected[p][1].min(end);
            None
        } else {
            let row = image.horizontal(y, budget)?;
            y += 1;
            row
        };
        if let (Some(previous), Some(current)) = (&mut pending, &row) {
            if previous.aligned(current) {
                previous.rows.end += 1;
                continue;
            }
        }
        if let Some(rule) = pending.take() {
            if image.clear_rule(&rule.sides, rule.rows.clone(), budget)? {
                if rules.len() >= 250_000 {
                    return Err("resource_limit: table line budget exceeded".into());
                }
                rules.push(rule);
            }
        }
        pending = row;
    }
    let mut rest = rules.as_slice();
    while let Some((first, tail)) = rest.split_first() {
        let len = 1 + tail.iter().take_while(|r| first.aligned(r)).count();
        let (group, later) = rest.split_at(len);
        if group.len() >= 4 {
            verify_group(&image, group, budget, capacity, output)?;
        }
        rest = later;
    }
    Ok(())
}
