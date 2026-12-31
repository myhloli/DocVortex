//! 可独立测量和绘制的排版单元。页外间距由上层在分页或组内合并时计算。
use super::{
    Context, Diagnostics, Location,
    canvas::{Canvas, MM, Pos},
    math::{Display, Placed},
    paragraph::Paragraph,
    spatial::Spatial,
    style::Style,
    table::Table,
};
use crate::raster::Prepared;
use docvortex_schema::{Diagnostic, InlineSpan, Result, compact_json};

pub(super) struct Flow {
    pub kind: Kind,
    pub width: f64,
    pub height: f64,
    pub before: f64,
    pub after: f64,
}
pub(super) enum Kind {
    Text(Box<Paragraph>),
    Image(Box<Prepared>, u16),
    Display(Box<Display>, Placed, Location),
    Placeholder(Box<Paragraph>),
    Table(Box<Table>),
    Spatial(Box<Spatial>),
}
impl Flow {
    /// 为静态尺寸单元指定占用空间，文本或公式在试排后补足实际尺寸。
    pub fn new(kind: Kind, width: f64, height: f64, before: f64, after: f64) -> Self {
        Self {
            kind,
            width,
            height,
            before,
            after,
        }
    }
    /// 构建静态表格，其行列布局由已选列宽确定。
    pub fn table(t: Table) -> Self {
        Self::new(Kind::Table(Box::new(t)), 0., 0., 0., 0.)
    }
    /// 为重排模式创建具有固定高度和来源信息的失败占位框。
    pub fn placeholder(mut paragraph: Paragraph, width: f64, url: Option<&str>) -> Self {
        paragraph.append_location(url);
        paragraph.wrap((width - 16.).max(1.));
        Self::new(
            Kind::Placeholder(Box::new(paragraph)),
            width,
            18. * MM,
            5.,
            5.,
        )
    }
    /// 为行间公式保存独立的编号信息和诊断位置。
    pub fn display(display: Display, loc: Location) -> Self {
        Self::new(
            Kind::Display(Box::new(display), Placed::default(), loc),
            0.,
            0.,
            5.,
            7.,
        )
    }
    /// 将段落的段前、段后间距交给容器。
    pub fn paragraph(p: Paragraph) -> Self {
        let style = p.style;
        Self::new(Kind::Text(Box::new(p)), 0., 0., style.before, style.after)
    }
    /// 执行一次宽度约束下的测量并记录最终布局。
    pub fn wrap(&mut self, width: f64) {
        match &mut self.kind {
            Kind::Text(p) => {
                self.width = width;
                self.height = p.wrap(width)
            }
            Kind::Display(d, placed, _) => {
                *placed = d.fit(width, 10.5, None);
                self.width = placed.width;
                self.height = placed.height;
            }
            Kind::Table(t) => {
                self.width = t.width;
                self.height = t.height
            }
            Kind::Spatial(t) => {
                self.width = t.width;
                self.height = t.height
            }
            _ => (),
        }
    }
    /// 使用上次测得的排版结果绘制，不重复访问素材提供者。
    pub fn draw(&self, canvas: &mut Canvas, pos: Pos, logs: &mut Diagnostics) -> Result<()> {
        match &self.kind {
            Kind::Text(p) => p.draw(canvas, pos, 0..p.count(), logs),
            Kind::Placeholder(p) => {
                canvas.placeholder_box(pos, self.width, self.height);
                p.draw(
                    canvas,
                    pos.offset(8., (self.height - p.height) * 0.5),
                    0..p.count(),
                    logs,
                )
            }
            Kind::Image(img, angle) => canvas.image(pos, img, self.width, self.height, *angle),
            Kind::Display(d, placed, loc) => {
                let (size, tag) = placed.sizes();
                if size.min(tag.unwrap_or(size)) < 6. - 0.001 {
                    let tag = tag
                        .as_ref()
                        .map(compact_json)
                        .transpose()?
                        .unwrap_or("None".into());
                    logs.insert(Diagnostic::new(
                        "pdf_layout_small_text",
                        format!("Formula below 6 pt: formula={size:.4}, tag={tag}, {loc}"),
                        Some(loc.page),
                    ));
                }
                d.draw(canvas, pos, *placed);
                Ok(())
            }
            Kind::Table(t) => t.draw(canvas, pos, logs),
            Kind::Spatial(t) => t.draw(canvas, pos, logs),
        }
    }
    /// 同页约束只在标题后生效。
    pub fn keep(&self) -> bool {
        matches!(&self.kind,Kind::Text(p) if p.style.keep)
    }
    /// 读取局部最小文字字号及正文可参考的样式字号。
    pub fn font(&self, base: bool) -> Option<f64> {
        match &self.kind {
            Kind::Text(p) => {
                if base {
                    p.visible().then_some(p.style.size)
                } else {
                    Some(p.minimum_size())
                }
            }
            Kind::Table(t) => t.font(base),
            _ => None,
        }
    }
}
/// 在给定宽度下测量一组内容，相邻间距取较大值，第一项不留段前。
pub(super) fn measure(items: &mut [Flow], width: f64) -> (f64, f64) {
    let (mut w, mut h, mut after) = (0f64, 0f64, 0f64);
    for (i, f) in items.iter_mut().enumerate() {
        f.wrap(width);
        if i > 0 {
            h += after.max(f.before)
        }
        h += f.height;
        w = w.max(f.width);
        after = f.after;
    }
    (w, h)
}
/// 顺序绘制内部组，所有局部坐标应用容器等比缩放。
pub(super) fn paint<'a>(
    items: impl IntoIterator<Item = &'a Flow>,
    canvas: &mut Canvas,
    at: Pos,
    logs: &mut Diagnostics,
) -> Result<()> {
    let (mut y, mut after) = (0f64, 0f64);
    for (i, f) in items.into_iter().enumerate() {
        if i > 0 {
            y += after.max(f.before)
        }
        f.draw(canvas, at.offset(0., y), logs)?;
        y += f.height;
        after = f.after;
    }
    Ok(())
}
impl Context<'_> {
    /// 通用段落入口使用当前区域宽度作为行内公式的第一道约束。
    pub fn paragraph(
        &mut self,
        loc: Location,
        spans: &[InlineSpan],
        style: Style,
        anchor: Option<&str>,
    ) -> Flow {
        Flow::paragraph(Paragraph::new(
            self,
            loc,
            spans,
            style,
            anchor,
            self.available[0],
        ))
    }
    /// 纯文字与预格式化正文共用段落布局。
    pub fn plain(&mut self, loc: Location, text: &str, style: Style) -> Flow {
        self.paragraph(
            loc,
            &[InlineSpan::text(if text.is_empty() { " " } else { text })],
            style,
            None,
        )
    }
}
