//! 将逻辑阅读顺序放入 A4 内容框，保留标题、图注与可完整放置的短段落。
use super::{
    Context, Diagnostics,
    canvas::{A4, Canvas, EDGE, FRAME, Pos},
    flow::{self, Flow, Kind},
    paragraph::Paragraph,
    table::Table,
};
use crate::{RenderMode, planner::build_render_plan};
use docvortex_schema::{BlockType, MiddleJson, PAGE_AUXILIARY_BLOCK_TYPES, Result};
const EPS: f64 = 1e-6;
const WIDTH: f64 = FRAME[0];
const HEIGHT: f64 = FRAME[1];
const SHORT: f64 = HEIGHT * 0.25;

struct Frame<'a> {
    canvas: &'a mut Canvas,
    logs: &'a mut Diagnostics,
    y: f64,
    after: f64,
}
struct Group {
    items: Vec<Flow>,
    keep: bool,
    table: Option<usize>,
}

/// 计算组内间距和高度；外侧间距只在判断是否宜作为整组时计入。
fn extent<'a>(items: impl IntoIterator<Item = &'a Flow>, outer: bool) -> f64 {
    let (mut y, mut after, mut outside) = (0f64, None::<f64>, 0f64);
    for (i, f) in items.into_iter().enumerate() {
        if outer {
            if i == 0 {
                y += f.before;
            }
            outside = f.after;
        }
        // 容器外侧保留首尾样式，内部只在两个实际绘制的内容项之间合并间距。
        if f.height <= EPS {
            continue;
        }
        if let Some(after) = after {
            y += after.max(f.before);
        }
        y += f.height;
        after = Some(f.after);
    }
    y + outside
}
/// 保持重排容器的测量与绘制一致，原版面绘制仍按每个物理块的顺序计算。
fn visible(items: &[Flow]) -> impl Iterator<Item = &Flow> {
    items.iter().filter(|f| f.height > EPS)
}
/// 小段落尽量不跨页，其余单元根据可用高度拆分。
fn individual(story: &mut Vec<Group>, items: Vec<Flow>, protect: bool) {
    for f in items {
        let keep =
            protect && matches!(f.kind, Kind::Text(_)) && f.before + f.height + f.after <= SHORT;
        let table = matches!(f.kind, Kind::Table(_)).then_some(0);
        story.push(Group {
            items: vec![f],
            keep,
            table,
        })
    }
}
/// 优先保留一幅图和相邻短注释，必要时缩小图像以给标题、图注留足高度。
fn images(story: &mut Vec<Group>, mut items: Vec<Flow>) {
    if items.is_empty() {
        return;
    }
    let pictures = items
        .iter()
        .enumerate()
        .filter_map(|(i, f)| matches!(f.kind, Kind::Image(..)).then_some(i))
        .collect::<Vec<_>>();
    let short = extent(
        items.iter().filter(|f| !matches!(f.kind, Kind::Image(..))),
        true,
    ) <= SHORT;
    let total = extent(&items, true);
    if short && pictures.len() == 1 {
        let f = &mut items[pictures[0]];
        let limit = (HEIGHT - (total - f.height)).max(1.);
        if f.height > limit {
            f.width *= limit / f.height;
            f.height = limit
        }
    }
    if short && extent(&items, true) <= HEIGHT + EPS {
        story.push(Group {
            items,
            keep: true,
            table: None,
        });
        return;
    }
    match pictures.as_slice() {
        [] => individual(story, items, true),
        &[i] => {
            let (mut a, mut b) = (i, i + 1);
            while a > 0 && extent(&items[a - 1..i], true) <= SHORT {
                a -= 1
            }
            while b < items.len()
                && extent(items[a..i].iter().chain(&items[i + 1..=b]), true) <= SHORT
            {
                b += 1
            }
            let tail = items.split_off(b);
            let group = items.split_off(a);
            individual(story, items, true);
            if group.len() == 1 {
                individual(story, group, true)
            } else {
                images(story, group)
            }
            individual(story, tail, true);
        }
        _ => {
            let mut remaining = items.into_iter();
            let mut start = 0;
            for &cut in &pictures[1..] {
                images(story, remaining.by_ref().take(cut - start).collect());
                start = cut
            }
            images(story, remaining.collect())
        }
    }
}
/// 保留短表及其标题注释，长表单独登记前后文字用于分页时分配预算。
fn tables(story: &mut Vec<Group>, items: Vec<Flow>) {
    if items.is_empty() {
        return;
    }
    if extent(&items, true) <= HEIGHT * 0.5 {
        story.push(Group {
            items,
            keep: true,
            table: None,
        });
        return;
    }
    let mut pending = Vec::new();
    let mut group = Vec::new();
    let mut table = None;
    for f in items.into_iter().map(Some).chain([None]) {
        if f.as_ref()
            .is_some_and(|v| !matches!(v.kind, Kind::Table(_) | Kind::Placeholder(_)))
        {
            pending.push(f.unwrap());
            continue;
        }
        if let Some(index) = table.take() {
            if extent(&pending, true) <= SHORT {
                group.append(&mut pending)
            }
            story.push(Group {
                items: std::mem::take(&mut group),
                keep: false,
                table: Some(index),
            });
            individual(story, std::mem::take(&mut pending), true);
        } else if extent(&pending, true) > SHORT || f.is_none() {
            individual(story, std::mem::take(&mut pending), true)
        } else {
            group.append(&mut pending)
        }
        if let Some(f) = f {
            table = Some(group.len());
            group.push(f)
        }
    }
}
/// 完成语义合并与所有资源解析，随后才绘制，以保持诊断先后顺序。
fn story(ctx: &mut Context<'_>, middle: &MiddleJson) -> Vec<Group> {
    use BlockType::*;
    let mut story = vec![];
    let mut titles = vec![];
    for p in build_render_plan(middle, RenderMode::Default, false)
        .into_iter()
        .flatten()
    {
        if p.removed || PAGE_AUXILIARY_BLOCK_TYPES.contains(&p.block.kind) {
            continue;
        }
        let joined = (!p.text_contents.is_empty()).then(|| p.joined());
        let mut items = ctx.block(&p.block, p.page_idx, joined.as_deref(), false);
        for f in &mut items {
            f.wrap(WIDTH)
        }
        if items.len() == 1 && items[0].keep() {
            titles.append(&mut items);
            continue;
        }
        if matches!(p.block.kind, Image | Table | Chart) {
            titles.append(&mut items);
            items = std::mem::take(&mut titles)
        } else {
            individual(&mut story, std::mem::take(&mut titles), false)
        }
        match p.block.kind {
            Image => images(&mut story, items),
            Table | Chart if items.iter().any(|f| matches!(f.kind, Kind::Image(..))) => {
                images(&mut story, items)
            }
            Table | Chart => tables(&mut story, items),
            _ => individual(
                &mut story,
                items,
                matches!(p.block.kind, Text | RefText | List),
            ),
        }
    }
    individual(&mut story, titles, false);
    story
}
impl Frame<'_> {
    /// 新页不继承上一页的段后空白。
    fn advance(&mut self) {
        self.canvas.page(A4);
        self.y = 0.;
        self.after = 0.;
    }
    /// 页首零高度段落仍可能带有段后间距，不能据内容高度单独判定新页。
    fn at_top(&self) -> bool {
        self.y == 0. && self.after == 0.
    }
    /// 合并相邻间距，避免在新页顶部保留段前。
    fn gap(&self, f: &Flow) -> f64 {
        if self.at_top() {
            0.
        } else {
            f.before.max(self.after)
        }
    }
    /// 内容框内坐标转换为页面坐标。
    fn pos(&self, delta: f64) -> Pos {
        Pos::new(EDGE, EDGE + self.y + delta)
    }
    /// 顺序绘制已经确认能完整放入的组。
    fn whole(&mut self, items: &[Flow], height: f64) -> Result<()> {
        self.y += self.gap(&items[0]);
        flow::paint(visible(items), self.canvas, self.pos(0.), self.logs)?;
        self.y += height;
        self.after = items.last().unwrap().after;
        Ok(())
    }
    /// 长段落按行引用切分，避免每一页都重复复制和测量剩余文本。
    fn paragraph(&mut self, p: &Paragraph) -> Result<()> {
        let mut start = 0;
        while start < p.count() {
            let gap = if start > 0 || self.at_top() {
                0.
            } else {
                self.after.max(p.style.before)
            };
            let mut end = p.fit_lines(start, HEIGHT - self.y - gap);
            if start == end {
                if !self.at_top() {
                    self.advance();
                    continue;
                }
                end += 1
            }
            let h = p.range_height(start..end);
            let scale = (HEIGHT / h).min(1.);
            p.draw(
                self.canvas,
                self.pos(gap).scaled(scale),
                start..end,
                self.logs,
            )?;
            self.y += gap + h * scale;
            start = end;
            if start < p.count() {
                self.advance()
            }
        }
        self.after = p.style.after;
        Ok(())
    }
    /// 为带注释表格留出首段标题和末段题注空间，超高行只在新页拆分。
    fn table(&mut self, group: &[Flow], index: usize, t: &Table) -> Result<()> {
        let before = extent(&group[..=index], false) - t.height;
        let after = extent(&group[index..], false) - t.height;
        let mut start = 0;
        let mut previous = None;
        while start < t.heights.len() {
            let first = start == 0 && previous.is_none();
            let gap = if first {
                self.gap(&group[0]) + before
            } else {
                0.
            };
            let mut budget = HEIGHT - self.y - gap;
            // 一条超高行在本页结束后，后续行继续使用当前表头。
            let mut repeat = if !self.at_top()
                || start == 0
                || start < t.repeat
                || t.heights[..t.repeat].iter().sum::<f64>() >= HEIGHT
            {
                0
            } else {
                t.repeat
            };
            // 续页只试排本页能容纳的内容，不反复遍历超长段落的所有后续行。
            if after > 0. {
                let available = budget
                    - t.heights[..repeat].iter().sum::<f64>()
                    - t.heights[start + 1..].iter().sum::<f64>();
                let fits = if previous.is_some() {
                    t.partial(start, previous.as_ref(), available)
                        .is_some_and(|part| part.done)
                } else {
                    t.heights[start] <= available + EPS
                };
                if fits {
                    budget -= after
                }
            }
            let mut stop = start;
            if previous.is_none() {
                (stop, repeat) = t.fit_rows(start, budget, self.at_top(), repeat)
            }
            if stop == start && !self.at_top() {
                self.advance();
                continue;
            }
            if first {
                flow::paint(
                    visible(&group[..index]),
                    self.canvas,
                    self.pos(self.gap(&group[0])),
                    self.logs,
                )?
            }
            self.y += gap;
            if stop > start {
                t.draw_rows(
                    self.canvas,
                    self.pos(0.),
                    self.logs,
                    start..stop,
                    repeat,
                    None,
                )?;
                self.y += t.heights[start..stop].iter().sum::<f64>()
                    + t.heights[..repeat].iter().sum::<f64>();
                start = stop;
            } else {
                let row = if first && t.repeat < t.heights.len() {
                    t.repeat
                } else {
                    start
                };
                if row > start {
                    repeat = row
                }
                let hh = t.heights[..repeat].iter().sum::<f64>();
                let left = budget - hh;
                if let Some(part) = t.partial(row, previous.as_ref(), left) {
                    t.draw_rows(
                        self.canvas,
                        self.pos(0.),
                        self.logs,
                        row..row + 1,
                        repeat,
                        Some(&part),
                    )?;
                    self.y += part.height + hh;
                    let done = part.done;
                    start = row + usize::from(done);
                    previous = (!done).then_some(part);
                    if done && start < t.heights.len() {
                        self.after = 0.;
                        continue;
                    }
                } else {
                    // 超高的独立对象需要缩放。若已分页，仅缩放没有输出的文字。
                    let rest = previous
                        .as_ref()
                        .and_then(|part| t.partial(row, Some(part), f64::INFINITY));
                    let h = hh + rest.as_ref().map_or(t.heights[row], |part| part.height);
                    let scale = (budget / h.max(EPS)).clamp(EPS, 1.);
                    t.draw_rows(
                        self.canvas,
                        self.pos(0.).scaled(scale),
                        self.logs,
                        row..row + 1,
                        repeat,
                        rest.as_ref(),
                    )?;
                    self.y += h * scale;
                    start = row + 1;
                    previous = None;
                }
            }
            if start < t.heights.len() {
                self.advance()
            }
        }
        if let Some(next) = visible(&group[index + 1..]).next() {
            flow::paint(
                visible(&group[index + 1..]),
                self.canvas,
                self.pos(next.before.max(group[index].after)),
                self.logs,
            )?;
            self.y += after;
        }
        self.after = group.last().unwrap().after;
        Ok(())
    }
    /// 放置一个正常组或调用对应的分页策略。
    fn group(&mut self, g: &Group) -> Result<()> {
        let h = extent(&g.items, false);
        let f = &g.items[0];
        if self.y + self.gap(f) + h <= HEIGHT + EPS {
            return self.whole(&g.items, h);
        }
        if !g.keep {
            if let Some(index) = g.table
                && let Kind::Table(t) = &g.items[index].kind
            {
                return self.table(&g.items, index, t);
            }
            if let Kind::Text(p) = &f.kind {
                return self.paragraph(p);
            }
        }
        if !self.at_top() {
            self.advance()
        }
        if h > HEIGHT + EPS {
            let scale = HEIGHT / h;
            flow::paint(
                visible(&g.items),
                self.canvas,
                self.pos(0.).scaled(scale),
                self.logs,
            )?;
            self.y = HEIGHT;
            self.after = 0.;
            return Ok(());
        }
        self.whole(&g.items, h)
    }
}
/// 生成重排文档，空正文保留一页，连续标题尽量与首个正文组一起放置。
pub(super) fn render(
    ctx: &mut Context<'_>,
    middle: &MiddleJson,
    canvas: &mut Canvas,
) -> Result<()> {
    let story = story(ctx, middle);
    let mut frame = Frame {
        canvas,
        logs: &mut ctx.diagnostics,
        y: 0.,
        after: 0.,
    };
    frame.advance();
    place(&mut frame, &story)
}
/// 在已打开的页面放置完整阅读顺序，标题与其后的第一组共同判断能否放下。
fn place(frame: &mut Frame<'_>, story: &[Group]) -> Result<()> {
    // 短段和图片保护组已经是独立容器，不能再次被识别成待合并的裸标题。
    let heading = |g: &Group| !g.keep && g.items.len() == 1 && g.items[0].keep();
    let mut bound_until = 0;
    for (i, g) in story.iter().enumerate() {
        if i >= bound_until && heading(g) {
            let mut end = i + 1;
            while end < story.len() && heading(&story[end]) {
                end += 1
            }
            // 标题簇与首个后续组只尝试一次整组换页。整组过高时也应从新页开始再按单项拆分。
            bound_until = end;
            if !frame.at_top() {
                let items = story[i..(end + 1).min(story.len())]
                    .iter()
                    .flat_map(|g| &g.items);
                let total = extent(items, false);
                if total + frame.gap(&g.items[0]) + frame.y > HEIGHT + EPS {
                    frame.advance()
                }
            }
        }
        frame.group(g)?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "reflow_cases.rs"]
mod cases;
