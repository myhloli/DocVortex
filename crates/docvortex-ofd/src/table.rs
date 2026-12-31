//! 只对闭合线框复原逻辑单元格。每份文档共享相交检查预算，图片整幅落入唯一格才并入表格。
use super::{assembly::same_baseline, geometry::*, path::Axis, scene::Scene, text::Line, *};
use docvortex_common::assets::escape_html;
use docvortex_core::{
    geometry::contains,
    ofd_tables::{self as core, AxisLine, Budget, Outcome},
};
use std::fmt::Write;
const TOL: f64 = 0.6;
pub(crate) struct Table {
    pub bbox: BBox,
    pub order: usize,
    pub html: String,
    pub text: Vec<usize>,
    pub images: Vec<usize>,
}
struct Grid {
    xs: Vec<f64>,
    ys: Vec<f64>,
    cells: Vec<[usize; 4]>,
    bbox: BBox,
    order: usize,
    text: Vec<usize>,
}
impl Axis {
    /// 将轴向笔画变为中心点坐标和切向区间。
    fn core(self) -> AxisLine {
        let k = usize::from(self.horizontal);
        AxisLine {
            horizontal: self.horizontal,
            coordinate: center(self.bbox)[k],
            start: self.bbox[1 - k],
            end: self.bbox[3 - k],
        }
    }
}
/// 按固定版的补偿浮点求和计算轨道均值，避免临界位置改变单元格归属。
fn mean(values: impl Iterator<Item = f64>) -> f64 {
    let (mut sum, mut rem, mut count) = (0_f64, 0., 0);
    for x in values {
        let t = sum + x;
        rem += if sum.abs() >= x.abs() {
            (sum - t) + x
        } else {
            (x - t) + sum
        };
        sum = t;
        count += 1
    }
    (sum + rem) / count as f64
}
/// 对齐重复的轴线并连接小断口，按最早绘制顺序参与页面排序。
fn normalized(input: &[Axis]) -> Vec<(AxisLine, usize)> {
    let mut lines = input
        .iter()
        .map(|l| (l.core(), l.order, l.width))
        .collect::<Vec<_>>();
    lines.sort_by(|(a, ..), (b, ..)| {
        b.horizontal
            .cmp(&a.horizontal)
            .then(a.coordinate.total_cmp(&b.coordinate))
            .then(a.start.total_cmp(&b.start))
            .then(a.end.total_cmp(&b.end))
    });
    let mut result = vec![];
    let mut pos = 0;
    while pos < lines.len() {
        let (first, ..) = lines[pos];
        let begin = pos;
        pos += 1;
        while pos < lines.len()
            && lines[pos].0.horizontal == first.horizontal
            && (lines[pos].0.coordinate - first.coordinate).abs() <= TOL
        {
            pos += 1
        }
        let row = &mut lines[begin..pos];
        let coordinate = mean(row.iter().map(|(l, ..)| l.coordinate));
        let order = row.iter().map(|(_, i, _)| *i).min().unwrap();
        // 合并轨道以最大线宽重建笔画框，再取中心，保留端点舍入。
        let half = row.iter().map(|(_, _, w)| *w).reduce(f64::max).unwrap() / 2.;
        let coordinate = ((coordinate - half) + (coordinate + half)) / 2.;
        row.sort_by(|(a, ..), (b, ..)| a.start.total_cmp(&b.start).then(a.end.total_cmp(&b.end)));
        let mut segments = Vec::<AxisLine>::new();
        for &(line, ..) in row.iter() {
            if let Some(last) = segments.last_mut()
                && line.start <= last.end + 0.8
            {
                last.end = last.end.max(line.end)
            } else {
                segments.push(AxisLine { coordinate, ..line })
            }
        }
        result.extend(segments.into_iter().map(|s| (s, order)));
    }
    result
}
/// 仅聚合相邻坐标，避免一条细线的左右边界被当作两列。
fn coords(lines: &[AxisLine], horizontal: bool) -> Vec<f64> {
    let mut numbers: Vec<_> = lines
        .iter()
        .filter(|l| l.horizontal == horizontal)
        .map(|l| l.coordinate)
        .collect();
    numbers.sort_by(f64::total_cmp);
    numbers
        .chunk_by(|a, b| b - a <= TOL)
        .map(|s| mean(s.iter().copied()))
        .collect()
}
/// 更新全局计费，达到上限必须返回可定位错误。
fn finish<T>(
    result: std::result::Result<Outcome<T>, String>,
    budget: &mut Budget,
) -> Result<Option<T>> {
    let out = result.map_err(parse_error)?;
    budget.count = out.budget_count;
    if out.exceeded {
        return Err(exceeded(format!(
            "max_table_intersection_checks={}",
            budget.limit
        )));
    }
    Ok(out.value)
}
/// 命中共享边界时取最靠前的格子。
fn position(coords: &[f64], value: f64) -> Option<usize> {
    coords
        .windows(2)
        .position(|w| value >= w[0] - TOL && value <= w[1] + TOL)
}
impl Grid {
    /// 根据单元格合并拓扑为基础格分配所属的内容锚点。
    fn render(self, scene: &Scene) -> Option<Table> {
        let (rows, cols) = (self.ys.len() - 1, self.xs.len() - 1);
        let mut owners = vec![0; rows * cols];
        for (index, &[r, c, b, e]) in self.cells.iter().enumerate() {
            for i in r..b {
                owners[i * cols + c..i * cols + e].fill(index)
            }
        }
        let mut groups = vec![Vec::<Line>::new(); self.cells.len()];
        for &i in &self.text {
            let l = &scene.lines[i];
            let [x, y] = center(l.bbox);
            if let (Some(r), Some(c)) = (position(&self.ys, y), position(&self.xs, x)) {
                groups[owners[r * cols + c]].push(l.clone())
            }
        }
        let mut values = vec![Vec::<(BBox, usize, String)>::new(); groups.len()];
        let mut count = 0;
        for (idx, lines) in groups.into_iter().enumerate() {
            let lines = same_baseline(&lines);
            count += lines.len();
            for l in lines {
                if !l.text.trim().is_empty() {
                    values[idx].push((l.bbox, l.order, l.html()))
                }
            }
        }
        if count < 2 {
            return None;
        }
        let mut images = vec![];
        for (i, image) in scene.images.iter().enumerate() {
            let Some(uri) = &image.payload else { continue };
            let [x, y, w, h] = image.bbox;
            let mut matches = self.cells.iter().enumerate().filter(|(_, cell)| {
                let [r, c, b, e] = **cell;
                self.xs[c] - TOL <= x
                    && w <= self.xs[e] + TOL
                    && self.ys[r] - TOL <= y
                    && h <= self.ys[b] + TOL
            });
            if let Some((idx, _)) = matches.next()
                && matches.next().is_none()
            {
                let width = ((w - x) * 96. / 25.4).round_ties_even().max(1.) as usize;
                let src = escape_html(uri, true);
                values[idx].push((
                    image.bbox,
                    image.order,
                    format!(r#"<img src="{src}" width="{width}">"#),
                ));
                images.push(i)
            }
        }
        let mut html = String::from("<table>");
        for row in 0..rows {
            html.push_str("<tr>");
            for col in 0..cols {
                let idx = owners[row * cols + col];
                let [r, c, b, e] = self.cells[idx];
                if (r, c) != (row, col) {
                    continue;
                }
                html.push_str("<td");
                if b - r > 1 {
                    write!(html, " rowspan=\"{}\"", b - r).unwrap()
                }
                if e - c > 1 {
                    write!(html, " colspan=\"{}\"", e - c).unwrap()
                }
                html.push('>');
                let items = &mut values[idx];
                items.sort_by(|a, b| {
                    a.0[1]
                        .total_cmp(&b.0[1])
                        .then(a.0[0].total_cmp(&b.0[0]))
                        .then(a.1.cmp(&b.1))
                });
                for (i, (_, _, s)) in items.iter().enumerate() {
                    if i > 0 {
                        html.push_str("<br>")
                    }
                    html.push_str(s)
                }
                html.push_str("</td>");
            }
            html.push_str("</tr>");
        }
        html.push_str("</table>");
        Some(Table {
            bbox: self.bbox,
            order: self.order,
            html,
            text: self.text,
            images,
        })
    }
}
/// 候选按面积从大到小认领，输出按页面位置稳定排序。
pub(crate) fn recover(scene: &Scene, budget: &mut Budget) -> Result<Vec<Table>> {
    let tracks = normalized(&scene.axes);
    if !(4..=2000).contains(&tracks.len()) || scene.lines.len() < 2 {
        return Ok(vec![]);
    }
    let all: Vec<_> = tracks.iter().map(|&(l, _)| l).collect();
    let groups = finish(core::components(&all, *budget), budget)?.unwrap_or_default();
    let mut grids = vec![];
    for group in groups {
        let lines: Vec<_> = group.iter().map(|&i| all[i]).collect();
        let xs = coords(&lines, false);
        let ys = coords(&lines, true);
        if xs.len() < 2
            || ys.len() < 2
            || (xs.len() - 1) * (ys.len() - 1) > 10_000
            || !core::closed_frame(&xs, &ys, &lines).map_err(parse_error)?
        {
            continue;
        }
        let Some(cells) = finish(core::logical_cells(&xs, &ys, &lines, *budget), budget)? else {
            continue;
        };
        let bbox = [xs[0], ys[0], *xs.last().unwrap(), *ys.last().unwrap()];
        let text: Vec<_> = scene
            .lines
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                (intersect(bbox, l.bbox).is_some() && contains(bbox, center(l.bbox))).then_some(i)
            })
            .collect();
        if text.len() < 2 {
            continue;
        }
        let order = group.iter().map(|&i| tracks[i].1).min().unwrap_or_default();
        grids.push(Grid {
            xs,
            ys,
            bbox,
            order,
            cells,
            text,
        })
    }
    let by_box = |a: BBox, b: BBox| a[1].total_cmp(&b[1]).then(a[0].total_cmp(&b[0]));
    grids.sort_by(|a, b| {
        area(b.bbox)
            .total_cmp(&area(a.bbox))
            .then(by_box(a.bbox, b.bbox))
    });
    let mut selected = Vec::<Table>::new();
    for grid in grids {
        if selected
            .iter()
            .all(|t| intersect(t.bbox, grid.bbox).is_none())
            && let Some(table) = grid.render(scene)
        {
            selected.push(table)
        }
    }
    selected.sort_by(|a, b| by_box(a.bbox, b.bbox).then(a.order.cmp(&b.order)));
    Ok(selected)
}
