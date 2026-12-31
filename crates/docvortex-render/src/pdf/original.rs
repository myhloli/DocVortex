//! 以源页尺寸放置每个块，分阶段测量正文、统一标题字号、安排公式和结构表格。
use super::{
    Context, Diagnostics, Location,
    canvas::{Canvas, Pos},
    flow::{self, Flow, Kind},
};
use docvortex_schema::{
    Block, BlockType, Diagnostic, MiddleJson, PAGE_AUXILIARY_BLOCK_TYPES, Result, compact_json,
    inline_text, invalid,
};
use std::collections::BTreeMap;
mod regions;
mod title;

const EPS: f64 = 0.001;
const GAP: f64 = 2.;
type Rect = [f64; 4];

#[derive(Clone, Copy, Debug, Default)]
struct Fit {
    scale: f64,
    width: f64,
    height: f64,
    small: bool,
}
impl Fit {
    /// 选择能完整放入目标区域的测量结果，保留千分之一点容差。
    fn fits(&self, r: Rect) -> bool {
        self.width <= r[2] - r[0] + EPS && self.height <= r[3] - r[1] + EPS
    }
}

struct Title {
    group: String,
    base: f64,
    reference: f64,
    right: f64,
    target: f64,
    common: f64,
}
struct Item {
    loc: Location,
    flows: Vec<Flow>,
    original: Rect,
    width: f64,
    draw: Option<Rect>,
    fit: Fit,
    body: Option<f64>,
    long: bool,
    title: Option<Title>,
}
struct Page {
    size: [f64; 2],
    items: Vec<Item>,
}
/// 保留浮点完整有效位，诊断坐标与原始元组形式相同。
fn tuple(r: Rect) -> String {
    let numbers = r.map(|x| compact_json(&x).expect("finite layout coordinate"));
    format!("({})", numbers.join(", "))
}
/// 文档和同栏参考字号都采用未截断的样本中位数。
fn median(values: impl Iterator<Item = f64>) -> Option<f64> {
    let mut v = values.collect::<Vec<_>>();
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n == 0 {
        None
    } else if n.is_multiple_of(2) {
        Some((v[n / 2 - 1] + v[n / 2]) * 0.5)
    } else {
        Some(v[n / 2])
    }
}
impl Item {
    /// 独立公式按同栏文字安排，混合组仍按整体排版。
    fn display(&self) -> bool {
        self.flows.len() == 1 && matches!(self.flows[0].kind, Kind::Display(..))
    }
    /// 结构表格的试排在标题、公式确定后进行。
    fn spatial(&self) -> bool {
        self.flows
            .iter()
            .any(|f| matches!(f.kind, Kind::Spatial(_)))
    }
    /// 在给定区域先按九折逐步缩小，达到最低字号后再整体等比缩放。
    fn fit_block(&mut self, width: f64, height: f64, initial: f64, base: Option<f64>) -> Fit {
        let minimum = self
            .flows
            .iter()
            .filter_map(|f| f.font(false))
            .reduce(f64::min);
        let min_scale = (6. / base.or(minimum).unwrap_or(6.)).min(1.);
        let mut scale = initial;
        loop {
            let (w, h) = flow::measure(&mut self.flows, width / scale);
            let fits = w * scale <= width + EPS && h * scale <= height + EPS;
            if fits || scale <= min_scale {
                if !fits {
                    scale = scale.min(width / w.max(EPS)).min(height / h.max(EPS))
                }
                return Fit {
                    scale,
                    width: w * scale,
                    height: h * scale,
                    small: !fits && minimum.is_some_and(|size| size * scale < 6.),
                };
            }
            scale = (scale * 0.9).max(min_scale)
        }
    }
    /// 只报告最后选用的缩放和低于可读阈值的结果，试排失败不写入版本诊断。
    fn paint(&self, canvas: &mut Canvas, logs: &mut Diagnostics) -> Result<()> {
        let scale = self.fit.scale;
        if self.fit.small {
            self.loc.report(
                logs,
                "pdf_layout_small_text",
                format_args!("Block fitted below 6 pt (scale={scale:.4})"),
            )
        }
        if scale < 0.999 {
            self.loc.report(
                logs,
                "pdf_layout_scaled",
                format_args!("Block fitted at scale={scale:.4}"),
            )
        }
        let [x, y, ..] = self.draw.unwrap_or(self.original);
        flow::paint(&self.flows, canvas, Pos::new(x, y).scaled(scale), logs)
    }
}
impl Page {
    /// 有完整子框的容器按原位置展开，否则将内部内容整体约束在父框中。
    fn push(
        &mut self,
        ctx: &mut Context<'_>,
        page: usize,
        b: &Block,
        index_entry: bool,
    ) -> Result<()> {
        use BlockType::*;
        let loc = Location::new(page, b);
        if matches!(b.kind, Image | Chart | Table | Code | List | Index) {
            if b.children().iter().all(|c| c.bbox.is_some()) {
                for child in b.children() {
                    self.push(ctx, page, child, index_entry || b.kind == Index)?
                }
                return Ok(());
            }
            loc.report(
                &mut ctx.diagnostics,
                "pdf_layout_approximate",
                "Missing child bbox; fitting the group inside its parent",
            )
        }
        let [pw, ph] = self.size;
        let [x0, y0, x1, y1] = b.bbox.ok_or_else(|| invalid("Missing layout bbox"))?;
        let (width, height) = ((x1 - x0) * pw, (y1 - y0) * ph);
        let (x, bottom) = (x0 * pw, ph - (1. - y1) * ph);
        let original = [x, bottom - height, x + width, bottom];
        ctx.available = [width, height];
        let mut flows = ctx.block(b, page, None, index_entry);
        let base = flows.iter().filter_map(|f| f.font(true)).reduce(f64::min);
        let title = if !index_entry
            && matches!(b.kind, DocTitle | ParagraphTitle)
            && let Some(base) = base
        {
            for f in &mut flows {
                if let Kind::Text(p) = &mut f.kind {
                    p.title = true
                }
            }
            Some(Title {
                group: format!("{}:level={}", b.kind, b.level.unwrap_or(1)),
                reference: 0.,
                right: original[2],
                target: 0.,
                common: 0.,
                base,
            })
        } else {
            None
        };
        let mut item = Item {
            loc,
            flows,
            original,
            width,
            draw: None,
            fit: Fit::default(),
            body: None,
            long: false,
            title,
        };
        if item.title.is_none() && !item.display() && !item.spatial() {
            item.fit = item.fit_block(width, height, 1., None);
            if matches!(b.kind, Text | RefText) && !index_entry {
                item.body = base.map(|s| s * item.fit.scale);
                item.long = item.body.is_some()
                    && inline_text(b.spans())
                        .chars()
                        .filter(|c| !c.is_whitespace())
                        .take(20)
                        .count()
                        >= 20;
            }
        }
        self.items.push(item);
        Ok(())
    }
}
/// 原版渲染只消耗语义文档与素材，选页、乱序页和空白页全部保留。
pub(super) fn render(
    ctx: &mut Context<'_>,
    middle: &MiddleJson,
    sizes: &BTreeMap<usize, [u64; 2]>,
    canvas: &mut Canvas,
) -> Result<()> {
    let mut pages = vec![];
    for source in &middle.pages {
        let mut page = Page {
            size: sizes[&source.page_idx].map(|v| v as f64),
            items: vec![],
        };
        for block in &source.blocks {
            page.push(ctx, source.page_idx, block, false)?
        }
        pages.push(page)
    }
    title::plan(&mut pages);
    for page in &mut pages {
        page.titles(&mut ctx.diagnostics)
    }
    for page in &mut pages {
        page.formulas(&mut ctx.diagnostics);
        page.tables(ctx);
        canvas.page(page.size);
        for item in &page.items {
            item.paint(canvas, &mut ctx.diagnostics)?
        }
    }
    debug_assert_eq!(canvas.count(), middle.pages.len());
    Ok(())
}
