//! 同一逻辑网格既能按重排等宽列绘制，也能基于内容的最窄和自然宽度自适应原版区域。
use super::{
    Context, Diagnostics, Location,
    canvas::{BORDER, Canvas, Pos, SURFACE},
    flow::{Flow, Kind},
    fonts::Font,
    paragraph::Paragraph,
    style::{CELL, Style},
};
use crate::{
    RenderFormat,
    cell::{self, Part},
    grid::{Cell, Grid, Layout, MAX_NESTED_TABLE_DEPTH, parse_tables},
    raster,
};
use docvortex_common::markup::{Markup, NodeId, ROOT};
use docvortex_schema::{InlineSpan, Result};
use std::{
    cell::OnceCell,
    collections::{BTreeMap, HashMap},
    ops::Range,
};

type Build<T> = std::result::Result<T, String>;
struct Content {
    spans: Vec<InlineSpan>,
    images: Vec<NodeId>,
    nested: Vec<NodeId>,
}
pub(super) struct Template {
    tree: Markup,
    grids: Vec<Grid>,
    cells: HashMap<NodeId, OnceCell<Build<Content>>>,
}
struct Builder<'a, 'b> {
    ctx: &'a mut Context<'b>,
    template: &'a Template,
    loc: Location,
    size: Option<f64>,
}
impl Template {
    /// 预检根表的形状与资源上限，延迟获取各格的内联内容。
    pub fn parse(s: &str, split: bool) -> Build<Self> {
        let tree = Markup::parse_explicit(s);
        let grids = parse_tables(
            &tree,
            ROOT,
            if split {
                Layout::Reflow
            } else {
                Layout::Strict
            },
        )?;
        let cells = tree
            .descendants(ROOT)
            .filter(|&id| matches!(tree[id].name.as_str(), "td" | "th"))
            .map(|id| (id, OnceCell::new()))
            .collect();
        Ok(Self { tree, grids, cells })
    }
    /// 分别缓存纯文本、当前层图片和直接嵌套表，避免每轮试排重走标签树。
    fn content(&self, id: NodeId) -> Build<&Content> {
        self.cells[&id]
            .get_or_init(|| {
                let spans = cell::parts(&self.tree, id, false)?
                    .into_iter()
                    .filter_map(|part| {
                        if let Part::Text(spans) = part {
                            Some(spans)
                        } else {
                            None
                        }
                    })
                    .flatten()
                    .collect();
                let mut images = Vec::new();
                let mut nested = Vec::new();
                let mut pending = self.tree[id]
                    .children
                    .iter()
                    .rev()
                    .copied()
                    .collect::<Vec<_>>();
                while let Some(j) = pending.pop() {
                    match self.tree[j].name.as_str() {
                        "img" => images.push(j),
                        "table" => {
                            nested.push(j);
                            continue;
                        }
                        _ => (),
                    }
                    pending.extend(self.tree[j].children.iter().rev().copied());
                }
                Ok(Content {
                    spans,
                    images,
                    nested,
                })
            })
            .as_ref()
            .map_err(Clone::clone)
    }
    /// 生成一个或多个独立网格，分片时使用紧凑边距。
    pub fn build(
        &self,
        ctx: &mut Context<'_>,
        loc: Location,
        width: f64,
        size: Option<f64>,
    ) -> Build<Vec<Table>> {
        if width <= 0. {
            return Err("available_width must be positive".into());
        }
        let mut builder = Builder {
            ctx,
            template: self,
            loc,
            size,
        };
        let mut counts = HashMap::new();
        for g in &self.grids {
            *counts.entry(g.tag).or_insert(0usize) += 1
        }
        self.grids
            .iter()
            .map(|g| builder.grid(g, width, 1, counts[&g.tag] > 1))
            .collect()
    }
    /// 无行合并且纯文字时可先用每行的最少行高排除一定放不下的试验字号。
    pub fn minimum_height(&self, size: f64) -> Option<f64> {
        let mut h = 0.;
        for g in &self.grids {
            if g.cells.iter().any(|c| c.rowspan != 1) {
                return None;
            }
            let mut seen = vec![false; g.row_count];
            for cell in &g.cells {
                let c = self.content(cell.tag).ok()?;
                if !c.images.is_empty()
                    || !c.nested.is_empty()
                    || c.spans
                        .iter()
                        .any(|s| !matches!(s,InlineSpan::Text{styles,..}if styles.is_empty()))
                {
                    return None;
                }
                if c.spans
                    .iter()
                    .any(|s| matches!(s,InlineSpan::Text{content,..}if !content.trim().is_empty()))
                {
                    seen[cell.row] = true
                }
            }
            h += seen.iter().filter(|&&v| v).count() as f64 * (size * 11. / 8.5 + 2.);
        }
        Some(h + 2. * self.grids.len().saturating_sub(1) as f64)
    }
}

struct Plan {
    widths: Vec<f64>,
    minimum: f64,
    preferred: f64,
}
struct Contents {
    cell: Cell,
    items: Vec<Flow>,
}
/// 同一行内的各列有各自的续排起点，不能用最长列的行号代替其余列。
pub(super) struct RowPart {
    lines: Vec<Range<usize>>,
    continued: bool,
    pub height: f64,
    pub done: bool,
}
pub(super) struct Table {
    pub width: f64,
    pub height: f64,
    pub repeat: usize,
    pub heights: Vec<f64>,
    plan: Plan,
    headers: Vec<usize>,
    padding: [f64; 2],
    contents: Vec<Contents>,
    owners: Vec<usize>,
    // 只有直接构建的宿主表格使用无边框、底对齐的默认样式，产品输入始终显式指定样式。
    #[cfg(test)]
    bare: bool,
}
impl Builder<'_, '_> {
    /// 单元格先绘制段落，再绘制同层图片和子表，空单元格保留最小行高。
    fn items(&mut self, cell: &Cell, width: f64, depth: usize) -> Build<Vec<Flow>> {
        let source = self.template.content(cell.tag)?;
        let mut items = vec![];
        let size = self.size.unwrap_or(CELL.size);
        let style = Style {
            base: if cell.is_header {
                Font::Bold
            } else {
                Font::Body
            },
            size,
            leading: size * 11. / 8.5,
            ..CELL
        };
        let max_width = if self.size.is_some() {
            f64::INFINITY
        } else {
            width
        };
        if !source.spans.is_empty() {
            items.push(Flow::paragraph(Paragraph::new(
                self.ctx,
                self.loc,
                &source.spans,
                style,
                None,
                max_width,
            )))
        }
        for &tag in &source.images {
            let node = &self.template.tree[tag];
            let src = node.attr("src").unwrap_or("");
            let alt = node.attr("alt").unwrap_or("image");
            let item = match raster::html(src, self.ctx.sources, RenderFormat::Pdf) {
                Ok(p) => self.ctx.image(p, width, None, self.size.is_some()),
                Err(e) => {
                    self.loc
                        .report(&mut self.ctx.diagnostics, "pdf_image_unavailable", e);
                    let lower = src.trim().to_ascii_lowercase();
                    let link = (lower.starts_with("http://") || lower.starts_with("https://"))
                        .then_some(src);
                    self.ctx.placeholder(
                        self.loc,
                        &format!("image unavailable: {alt}"),
                        link,
                        width,
                    )
                }
            };
            items.push(item)
        }
        for &nested in &source.nested {
            if depth >= MAX_NESTED_TABLE_DEPTH {
                return Err(format!(
                    "Nested table depth exceeds {MAX_NESTED_TABLE_DEPTH}"
                ));
            }
            for g in parse_tables(&self.template.tree, nested, Layout::Strict)? {
                items.push(Flow::table(self.grid(&g, width, depth + 1, false)?))
            }
        }
        if items.is_empty() {
            items.push(Flow::paragraph(Paragraph::new(
                self.ctx,
                self.loc,
                &[InlineSpan::text(" ")],
                style,
                None,
                max_width,
            )))
        }
        Ok(items)
    }

    /// 按合并列数从小到大分配宽度缺额，再在最小宽度与自然宽度之间插值。
    fn plan(&mut self, g: &Grid, width: f64, depth: usize) -> Build<Plan> {
        let Some(size) = self.size else {
            return Ok(Plan {
                widths: vec![width / g.column_count as f64; g.column_count],
                minimum: width,
                preferred: width,
            });
        };
        let mut minimum = vec![size + 4.; g.column_count];
        let mut preferred = minimum.clone();
        let mut cells = g.cells.iter().collect::<Vec<_>>();
        cells.sort_by_key(|c| c.colspan);
        for c in cells {
            let (mut low, mut high) = (0f64, 0f64);
            for f in self.items(c, (width - 4.).max(1.), depth)? {
                let (min, natural) = match f.kind {
                    Kind::Text(p) => p.widths(),
                    Kind::Table(t) => (t.plan.minimum, t.plan.preferred),
                    _ => (f.width, f.width),
                };
                low = low.max(min);
                high = high.max(1e6 - (1e6 - natural));
            }
            for (cols, need) in [(&mut minimum, low + 4.), (&mut preferred, high + 4.)] {
                let span = &mut cols[c.column..=c.end_column()];
                let deficit = (need - span.iter().sum::<f64>()).max(0.) / c.colspan as f64;
                for value in span {
                    *value += deficit
                }
            }
        }
        for (lo, hi) in minimum.iter().zip(&mut preferred) {
            *hi = lo.max(*hi)
        }
        let low = minimum.iter().sum::<f64>();
        let high = preferred.iter().sum::<f64>();
        let widths = if width <= low {
            minimum
        } else if width >= high {
            preferred
                .into_iter()
                .map(|v| v + (width - high) / g.column_count as f64)
                .collect()
        } else {
            let ratio = (width - low) / (high - low);
            minimum
                .into_iter()
                .zip(preferred)
                .map(|(a, b)| a + ratio * (b - a))
                .collect()
        };
        Ok(Plan {
            widths,
            minimum: low,
            preferred: high,
        })
    }

    /// 使用确定列宽物化表格，先确定普通行高，再按大格优先分摊跨行高度缺额。
    fn grid(&mut self, g: &Grid, width: f64, depth: usize, split: bool) -> Build<Table> {
        let plan = self.plan(g, width, depth)?;
        let [x, y] = if self.size.is_some() || split {
            [2., 1.]
        } else {
            [5., 4.]
        };
        self.arrange(g, plan, depth, [x, y])
    }
    /// 按确定的列宽与内边距分配行高，跨行约束和实际绘制共用计算结果。
    fn arrange(&mut self, g: &Grid, plan: Plan, depth: usize, [x, y]: [f64; 2]) -> Build<Table> {
        let mut heights = vec![0f64; g.row_count];
        let mut owners = vec![0usize; g.row_count * g.column_count];
        let mut contents = Vec::with_capacity(g.cells.len());
        let mut spans = BTreeMap::<(usize, usize), f64>::new();
        for (i, c) in g.cells.iter().enumerate() {
            let w = plan.widths[c.column..=c.end_column()].iter().sum::<f64>() - x * 2.;
            if w <= 0. {
                return Err("Merged table cannot fit within the available column width".into());
            }
            let mut items = self.items(c, w.max(1.), depth)?;
            let mut height = 2. * y;
            let last = items.len() - 1;
            for (j, f) in items.iter_mut().enumerate() {
                f.wrap(w);
                height += f.height;
                if j > 0 {
                    height += f.before
                }
                if j < last {
                    height += f.after
                }
            }
            for row in c.row..=c.end_row() {
                let base = row * g.column_count;
                owners[base + c.column..=base + c.end_column()].fill(i + 1);
            }
            if c.rowspan > 1 {
                let value = spans.entry((c.row, c.end_row())).or_default();
                *value = value.max(height)
            } else {
                // 仅有横向合并时，被覆盖列仍保留原版空格的默认十二点基准行高。
                if c.colspan > 1 {
                    height = height.max(12. + 2. * y)
                }
                heights[c.row] = heights[c.row].max(height)
            }
            contents.push(Contents { cell: *c, items });
        }
        for (i, row) in owners.chunks_exact(g.column_count).enumerate() {
            if row.contains(&0) {
                heights[i] = heights[i].max(12. + y * 2.)
            }
        }
        let mut constraints = spans.into_iter().collect::<Vec<_>>();
        constraints.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        let mut increase = vec![0.; g.row_count];
        for ((a, b), need) in constraints {
            let deficit = need - (a..=b).map(|r| heights[r] + increase[r]).sum::<f64>();
            if deficit > 1e-6 {
                for v in &mut increase[a..=b] {
                    *v += deficit / (b - a + 1) as f64
                }
            }
        }
        for (h, incr) in heights.iter_mut().zip(increase) {
            *h += incr
        }
        let repeat = (0..g.row_count)
            .take_while(|r| g.header_rows.contains(r))
            .count();
        Ok(Table {
            width: plan.widths.iter().sum(),
            height: measured_height(&heights),
            heights,
            repeat,
            headers: g.header_rows.clone(),
            padding: [x, y],
            plan,
            contents,
            owners,
            #[cfg(test)]
            bare: false,
        })
    }
}
impl Table {
    /// 取得所有单元格中实际存在的最小字号。
    pub fn font(&self, base: bool) -> Option<f64> {
        self.contents
            .iter()
            .flat_map(|c| &c.items)
            .filter_map(|f| f.font(base))
            .reduce(f64::min)
    }
    /// 整表输出，原版与嵌套表无需跨页重复表头。
    pub fn draw(&self, canvas: &mut Canvas, at: Pos, logs: &mut Diagnostics) -> Result<()> {
        self.draw_rows(canvas, at, logs, 0..self.heights.len(), 0, None)
    }
    /// 检查跨页切口是否落在水平合并组内部。
    fn crossing(&self, cut: usize) -> bool {
        self.contents
            .iter()
            .any(|v| v.cell.row < cut && v.cell.end_row() >= cut)
    }
    /// 表头超高时只在本次分页禁用重复。先寻找完整行组，首行组超过整页才允许在合并格内分页。
    pub fn fit_rows(&self, start: usize, budget: f64, top: bool, repeat: usize) -> (usize, usize) {
        let mut remaining = budget - self.heights[..repeat].iter().sum::<f64>();
        let mut cut = start;
        let mut safe = start;
        for i in start..self.heights.len() {
            remaining -= self.heights[i];
            if remaining < -1e-6 {
                break;
            }
            cut = i + 1;
            if !self.crossing(cut) {
                safe = cut
            }
        }
        if safe == self.heights.len() || safe > start.max(self.repeat) {
            return (safe, repeat);
        }
        if !top {
            return (start, repeat);
        }
        if cut > start.max(self.repeat) {
            let blocked = self
                .contents
                .iter()
                .filter(|c| c.cell.row < cut && c.cell.end_row() >= cut)
                .any(|c| {
                    let rows = c.cell.row.max(start)..cut;
                    c.cell.row >= start
                        && c.items.iter().map(|f| f.height).sum::<f64>() + 2. * self.padding[1]
                            > self.heights[rows].iter().sum::<f64>() + 1e-6
                });
            if !blocked {
                return (cut, repeat);
            }
            if let Some(first) = self
                .contents
                .iter()
                .map(|c| c.cell)
                .filter(|c| c.row > start.max(self.repeat) && c.row < cut && c.end_row() >= cut)
                .map(|c| c.row)
                .max()
            {
                return (first, repeat);
            }
        }
        if self.repeat >= cut
            && cut > start
            && (self.repeat == self.heights.len()
                || self.heights[..self.repeat].iter().sum::<f64>() >= budget)
        {
            return (cut, 0);
        }
        (start, repeat)
    }
    /// 各列独立测量当前页的可见行，保留跨页段落的硬换行和单元格上下间距。
    pub fn partial(&self, row: usize, previous: Option<&RowPart>, budget: f64) -> Option<RowPart> {
        if budget <= 0. {
            return None;
        }
        let mut height = 0f64;
        let mut lines = vec![0..0; self.plan.widths.len()];
        let mut done = true;
        for c in self.contents.iter().filter(|c| c.cell.row == row) {
            let [f] = c.items.as_slice() else { return None };
            let Kind::Text(p) = &f.kind else { return None };
            let col = c.cell.column;
            let first = previous.map_or(0, |prev| prev.lines[col].end);
            let last = p.fit_lines(first, budget - self.padding[1]);
            lines[col] = first..last;
            if first == p.count() {
                continue;
            }
            if last == first {
                return None;
            }
            height = height.max(p.range_height(first..last));
            done &= last == p.count();
        }
        if height == 0. && previous.is_none() {
            return None;
        }
        // 最后一行已画完而下边距仍超出切点时，续页只保留空单元格和必要的表头。
        let full = height + 2. * self.padding[1];
        done &= height == 0. || full <= budget + 1e-6;
        Some(RowPart {
            lines,
            continued: previous.is_some(),
            height: full.min(budget),
            done,
        })
    }
    /// 按源行号绘制页面片段，表头可重复，行内超高段落使用局部行区间。
    pub fn draw_rows(
        &self,
        canvas: &mut Canvas,
        at: Pos,
        logs: &mut Diagnostics,
        range: Range<usize>,
        repeat: usize,
        partial: Option<&RowPart>,
    ) -> Result<()> {
        let rows = (0..repeat).chain(range.clone()).collect::<Vec<_>>();
        let cols = self.plan.widths.len();
        let mut x = vec![0f64];
        let mut y = vec![0f64];
        for w in &self.plan.widths {
            x.push(x.last().unwrap() + w)
        }
        let mut positions = vec![None; self.heights.len()];
        for (local, &r) in rows.iter().enumerate() {
            let h = if r >= range.start {
                partial.map_or(self.heights[r], |part| part.height)
            } else {
                self.heights[r]
            };
            positions[r] = Some(local);
            if self.headers.contains(&r) {
                canvas.rect(at.offset(0., y[local]), self.width, h, SURFACE)
            }
            y.push(y[local] + h)
        }
        let [pad_x, pad_y] = self.padding;
        for c in &self.contents {
            let Some(local) = positions[c.cell.row] else {
                continue;
            };
            let pos = at.offset(x[c.cell.column] + pad_x, y[local] + pad_y);
            let mut cursor = 0.;
            #[cfg(test)]
            if self.bare && partial.is_none() {
                let h = self.heights[c.cell.row..=c.cell.end_row()]
                    .iter()
                    .sum::<f64>();
                cursor = (h - 2. * pad_y - c.items.iter().map(|f| f.height).sum::<f64>()).max(0.);
            }
            for (j, f) in c.items.iter().enumerate() {
                if j > 0 {
                    cursor += f.before
                }
                let origin = pos.offset(0., cursor);
                if let Some(part) = partial
                    && c.cell.row >= range.start
                    && let Kind::Text(p) = &f.kind
                {
                    let lines = &part.lines[c.cell.column];
                    if !lines.is_empty() {
                        p.draw(canvas, origin, lines.clone(), logs)?
                    }
                } else {
                    // 单元格内绘制流共用左内边距，独立图片的居中选项不参与列内定位。
                    f.draw(canvas, origin, logs)?;
                }
                cursor += f.height + f.after;
            }
        }
        #[cfg(test)]
        if self.bare {
            return Ok(());
        }
        canvas.round_lines(|canvas| {
            let same = |i: usize, j: usize| self.owners[i] != 0 && self.owners[i] == self.owners[j];
            for (j, &top) in y.iter().enumerate() {
                // 跨页切口仍在同一个单元格内部，保留纵线，不额外画出行边界。
                if partial.is_some_and(|part| {
                    (j == repeat && part.continued) || (j == rows.len() && !part.done)
                }) {
                    continue;
                }
                let mut start = 0;
                for col in 0..=cols {
                    if col == cols
                        || j > 0
                            && j < rows.len()
                            && same(rows[j - 1] * cols + col, rows[j] * cols + col)
                    {
                        if col > start {
                            canvas.line(
                                at.offset(x[start], top),
                                x[col] - x[start],
                                0.,
                                0.5,
                                BORDER,
                            )
                        }
                        start = col + 1;
                    }
                }
            }
            for (i, &left) in x.iter().enumerate() {
                let mut start = 0;
                for j in 0..=rows.len() {
                    if j == rows.len()
                        || i > 0 && i < cols && same(rows[j] * cols + i - 1, rows[j] * cols + i)
                    {
                        if j > start {
                            canvas.line(at.offset(left, y[start]), 0., y[j] - y[start], 0.5, BORDER)
                        }
                        start = j + 1;
                    }
                }
            }
        });
        Ok(())
    }
}

/// 从底行开始进行补偿求和，与固定页面的表格纵坐标使用同一浮点累加顺序。
fn measured_height(rows: &[f64]) -> f64 {
    let (mut total, mut correction) = (0., 0.);
    for h in rows.iter().rev() {
        let value = h - correction;
        let next = total + value;
        correction = (next - total) - value;
        total = next;
    }
    total
}

#[cfg(test)]
impl Template {
    /// 旧分页单测直接指定列宽与表格默认边距，跳过文档入口的自适应列宽。
    pub(super) fn fixed(
        &self,
        ctx: &mut Context<'_>,
        loc: Location,
        widths: Vec<f64>,
        padding: [f64; 2],
        repeat: usize,
    ) -> Table {
        let [g] = self.grids.as_slice() else {
            panic!("预期单个连续表格")
        };
        assert_eq!(g.column_count, widths.len());
        let w = widths.iter().sum::<f64>();
        let mut builder = Builder {
            ctx,
            template: self,
            loc,
            size: None,
        };
        let mut table = builder
            .arrange(
                g,
                Plan {
                    widths,
                    minimum: w,
                    preferred: w,
                },
                1,
                padding,
            )
            .unwrap();
        table.repeat = repeat;
        table.bare = true;
        // 未指定段落的空串使用宿主默认十二点行高，显式段落仍使用传入样式。
        for cell in &table.contents {
            if self.content(cell.cell.tag).unwrap().spans.is_empty() {
                let h = &mut table.heights[cell.cell.row];
                *h = h.max(12. + 2. * padding[1]);
            }
        }
        table.height = measured_height(&table.heights);
        table
    }
}
