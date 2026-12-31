//! 原版表格按真实行高选择字号，固定区域仍不足时再等比例缩放。
use super::{
    Context, Diagnostics, Location,
    canvas::{Canvas, Pos},
    flow::Flow,
    table::{Table, Template},
};
use docvortex_schema::{Block, Result};
type Trial<T> = std::result::Result<T, String>;
struct Candidate {
    tables: Vec<Table>,
    height: f64,
    width_ratio: f64,
    scale: f64,
    size: f64,
}
pub(super) struct Spatial {
    template: Template,
    block: Block,
    pub loc: Location,
    pub angle: u16,
    pub width: f64,
    pub height: f64,
    size: f64,
    scale: f64,
    tables: Vec<Table>,
    fallback: Option<Box<Flow>>,
    failure: Option<String>,
}
impl Spatial {
    /// 保存不可变表格结构和源块，待区域确定后仅物化最终选定的排版。
    pub fn new(template: Template, block: &Block, loc: Location, angle: u16) -> Self {
        Self {
            template,
            block: block.clone(),
            loc,
            angle,
            width: 0.,
            height: 0.,
            size: 8.5,
            scale: 1.,
            tables: vec![],
            fallback: None,
            failure: None,
        }
    }
    /// 计算当前区域中可见文字的实际字号。
    pub fn size(&self) -> f64 {
        self.size * self.scale
    }
    /// 区分保留结构与回退到图片或文字的结果。
    pub fn failed(&self) -> bool {
        self.fallback.is_some()
    }
    /// 试排指定字号，列宽超出和行高超出分别记录。
    fn trial(&self, ctx: &mut Context<'_>, width: f64, size: f64, scale: f64) -> Trial<Candidate> {
        let tables = self
            .template
            .build(ctx, self.loc, width / scale, Some(size))?;
        if tables.is_empty() {
            return Err("HTML contains no materializable table".into());
        }
        if tables
            .iter()
            .any(|t| !(t.width + t.height).is_finite() || t.width <= 0. || t.height <= 0.)
        {
            return Err("Invalid structured table dimensions".into());
        }
        let height =
            (tables.iter().map(|t| t.height).sum::<f64>() + 2. * (tables.len() - 1) as f64) * scale;
        let width_ratio = tables
            .iter()
            .map(|t| t.width * scale / width)
            .fold(0., f64::max);
        Ok(Candidate {
            tables,
            height,
            width_ratio,
            size,
            scale,
        })
    }
    /// 行高受列分配影响可能不单调，因此先逐档测量，再对六点字号二分等比缩放。
    fn choose(&self, ctx: &mut Context<'_>, width: f64, height: f64) -> Trial<Candidate> {
        for step in (60..=85).rev() {
            let size = step as f64 / 10.;
            if step > 60
                && self
                    .template
                    .minimum_height(size)
                    .is_some_and(|h| h > height + 0.001 + 1e-8)
            {
                continue;
            }
            let test = self.trial(ctx, width, size, 1.)?;
            if test.height <= height + 0.001 && test.width_ratio <= 1. + 1e-8 {
                return Ok(test);
            }
            if step > 60 {
                continue;
            }
            let mut low = 0.5f64.min(height / test.height).min(1. / test.width_ratio);
            let mut high = 1.;
            let mut best = loop {
                if low <= f64::EPSILON {
                    return Err("Invalid structured table dimensions".into());
                }
                let t = self.trial(ctx, width, 6., low)?;
                if t.height <= height && t.width_ratio <= 1. + 1e-8 {
                    break t;
                }
                low /= 2.;
            };
            for _ in 0..18 {
                let mid = (low + high) / 2.;
                let t = self.trial(ctx, width, 6., mid)?;
                if t.height <= height && t.width_ratio <= 1. + 1e-8 {
                    low = mid;
                    best = t
                } else {
                    high = mid
                }
            }
            return Ok(best);
        }
        Err("Invalid structured table dimensions".into())
    }
    /// 根据素材方向交换逻辑宽高，异常时只替换当前表格。
    pub fn fit(&mut self, ctx: &mut Context<'_>, width: f64, height: f64) {
        let (w, h) = (width.max(0.001), height.max(0.001));
        let rotate = matches!(self.angle, 90 | 270);
        let (lw, lh) = if rotate { (h, w) } else { (w, h) };
        if self.failure.is_none() {
            match self.choose(ctx, lw, lh) {
                Ok(t) => {
                    self.size = t.size;
                    self.scale = t.scale;
                    self.tables = t.tables;
                    (self.width, self.height) = if rotate {
                        (t.height, lw)
                    } else {
                        (lw, t.height)
                    };
                    // 只试画最终候选。丢弃整张临时画布，不把半张表、链接或字体状态带进正文。
                    let mut probe = Canvas::new();
                    probe.page([w, h]);
                    let result = self.draw(&mut probe, Pos::new(0., 0.), &mut Diagnostics::new());
                    #[cfg(test)]
                    let result = result.and_then(|()| match ctx.table_probe {
                        Some(draw) => draw(&mut probe),
                        None => Ok(()),
                    });
                    let Err(error) = result else { return };
                    self.failure = Some(format!(
                        "ValueError: {}",
                        error.message.chars().take(200).collect::<String>()
                    ));
                    self.tables.clear();
                }
                Err(message) => {
                    self.failure = Some(format!(
                        "PdfTableError: {}",
                        message.chars().take(200).collect::<String>()
                    ));
                }
            }
        }
        // 空白区域复试沿用本表已经确认的失败，仍按每个新矩形独立计算回退尺寸。
        let reason = self.failure.as_deref().unwrap_or("unavailable HTML");
        let mut f = ctx.table_fallback(&self.block, self.loc, [w, h], reason);
        f.wrap(w);
        self.scale = 1f64
            .min(w / f.width.max(0.001))
            .min(h / f.height.max(0.001));
        self.width = f.width * self.scale;
        self.height = f.height * self.scale;
        self.fallback = Some(Box::new(f));
    }
    /// 在固定区域内绘制最终选择的表格，多个根表之间保留两点间距。
    pub fn draw(&self, canvas: &mut Canvas, at: Pos, logs: &mut Diagnostics) -> Result<()> {
        if let Some(f) = &self.fallback {
            return f.draw(canvas, at.scaled(self.scale), logs);
        }
        canvas.rotated(at, [self.width, self.height], self.angle, |canvas, base| {
            let base = base.scaled(self.scale);
            let mut cursor = 0.;
            for t in &self.tables {
                t.draw(canvas, base.offset(0., cursor), logs)?;
                cursor += t.height + 2.
            }
            Ok(())
        })
    }
}
