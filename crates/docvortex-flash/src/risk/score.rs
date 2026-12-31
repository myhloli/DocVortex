//! 对同源证据仅保留较强者，按稳定的风险域顺序计算页级伪置信度。
use super::*;
use docvortex_schema::Diagnostic;
use indexmap::IndexMap;
const DOMAIN_NAMES: [&str; 4] = [
    "container_integrity",
    "fragmentation",
    "spatial_collision",
    "grouping_and_order",
];
const CONTAINER: usize = 0;
const FRAGMENTS: usize = 1;
const COLLISION: usize = 2;
const ORDER: usize = 3;
/// 一个物理页的布局质量与可解释证据。该分数表示结构启发式置信度。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageLayoutAssessment {
    pub confidence: f64,
    pub risk_points: u32,
    pub domain_points: IndexMap<String, u32>,
    pub primary_domain: Option<String>,
    pub reasons: Vec<String>,
}
#[derive(Default)]
struct Domains([Risk; 4]);
impl Domains {
    /// 域内同分保留先出现的理由，避免同一冲突重复扣分。
    fn record(&mut self, domain: usize, risk: Risk) {
        if risk.0 > self.0[domain].0 {
            self.0[domain] = risk
        }
    }
    /// 把确实存在的证据写入评分。
    fn add(&mut self, domain: usize, risk: Option<Risk>) {
        if let Some(r) = risk {
            self.record(domain, r)
        }
    }
    /// 检查单一风险域是否还需要后续昂贵的核验。
    fn below(&self, domain: usize, n: u32) -> bool {
        self.0[domain].0 < n
    }
    /// 按风险域原顺序合成概率，先把百分比舍入为整数再计算补值。
    fn finish(self) -> PageLayoutAssessment {
        let mut survived = 1.;
        let mut points = IndexMap::new();
        let mut order = Vec::new();
        for (i, (risk, _)) in self.0.iter().enumerate() {
            points.insert(DOMAIN_NAMES[i].to_owned(), *risk);
            if *risk > 0 {
                survived *= 1. - (*risk).min(100) as f64 / 100.;
                order.push(i);
            }
        }
        order.sort_by_key(|&i| std::cmp::Reverse(self.0[i].0));
        let primary_domain = order.first().map(|&i| DOMAIN_NAMES[i].to_owned());
        let risk_points = if order.is_empty() {
            0
        } else {
            (100_f64 * (1. - survived))
                .round_ties_even()
                .clamp(1., 100.) as u32
        };
        let reasons = order
            .into_iter()
            .map(|i| format!("{}: {}", DOMAIN_NAMES[i], self.0[i].1))
            .collect();
        PageLayoutAssessment {
            confidence: (100 - risk_points) as f64 / 100.,
            risk_points,
            domain_points: points,
            primary_domain,
            reasons,
        }
    }
    /// 先检查模型已有的归属、断段和碎片化证据，决定后续是否需要源页面。
    fn model(&mut self, bs: &[Block], ctx: &Context, checks: &impl Checks) {
        for d in ctx
            .diagnostics
            .iter()
            .filter(|d| d.page_index == Some(ctx.index))
        {
            match d.code.as_str() {
                diagnostics::output::TEXT => self.record(CONTAINER, (60, d.message.clone())),
                diagnostics::output::TABLE => self.record(CONTAINER, (40, d.message.clone())),
                _ => {}
            }
        }
        if let Some(s) = ctx.major.filter(|s| !s.is_empty()) {
            self.record(CONTAINER, (40, s.to_owned()))
        }
        let mut factors = checks.factors(bs);
        self.add(CONTAINER, factors.shift_remove("table_structure"));
        self.add(CONTAINER, factors.shift_remove("marginal_overlap"));
        self.add(ORDER, factors.shift_remove("marginal_intrusion"));
        if let Some((n, s)) = paragraph(bs) {
            self.record(ORDER, (if n >= 60 { 22 } else { 8 }, s))
        }
        self.add(FRAGMENTS, factors.shift_remove("formula_ownership"));
        self.add(FRAGMENTS, factors.shift_remove("grid_fragmentation"));
        if let Some(s) = program(bs, ctx.controls) {
            self.record(FRAGMENTS, (30, s))
        }
        if let Some((_, s)) = fragment::fragmented(bs) {
            self.record(FRAGMENTS, (60, s))
        }
        self.add(FRAGMENTS, checks.spatial(bs));
        if self.below(FRAGMENTS, 40)
            && let Some(s) = shards::shattered(bs)
        {
            self.record(FRAGMENTS, (40, s))
        }
        if self.below(FRAGMENTS, 20) && bands::shattered(bs) {
            self.record(
                FRAGMENTS,
                (20, "同栏多条显示公式横向碎裂，数学符号被单列为标题".into()),
            )
        }
        if self.below(FRAGMENTS, 20) && bands::marginal(bs) {
            self.record(
                FRAGMENTS,
                (
                    20,
                    "多个数学页眉碎片侵入同一公式，裁图内仍散落独立数学文本".into(),
                ),
            )
        }
    }
    /// 几何层和文字层各自按需读取，严格保留候选筛查和证据触发顺序。
    fn source(
        &mut self,
        bs: &mut [Block],
        r: &dyn Evidence,
        ctx: &Context,
        checks: &impl Checks,
    ) -> Result<()> {
        if r.has_vector()
            && self.below(CONTAINER, 60)
            && self.below(FRAGMENTS, 60)
            && !ctx.skip_vector
            && checks.wants(bs)
        {
            let (size, g) = r.vector()?;
            if let Some((kind, reason)) = checks.conflict(bs, size, g, r)? {
                let domain = if matches!(kind, "fragmented_symbol_matrix" | "unowned_bond_chains") {
                    FRAGMENTS
                } else {
                    CONTAINER
                };
                self.record(
                    domain,
                    (
                        if kind == "unowned_bond_chains" {
                            12
                        } else {
                            60
                        },
                        reason,
                    ),
                );
            }
        }
        if r.has_lines()
            && r.has_vector()
            && self.below(CONTAINER, 60)
            && bs
                .iter()
                .any(|p| p.k == "table" && p.upright() && geo::area(p.b) >= 0.08)
        {
            let (size, g) = r.vector()?;
            self.add(CONTAINER, checks.container(bs, size, r.lines()?, g));
        }
        if r.has_vector()
            && self.below(CONTAINER, 50)
            && !ctx.skip_grid
            && bs
                .iter()
                .filter(|p| matches!(p.k, "text" | "paragraph_title"))
                .take(2)
                .count()
                == 2
        {
            let (size, g) = r.vector()?;
            if let Some(reason) = grid::unowned(bs, size, g) {
                self.record(CONTAINER, (50, reason))
            }
        }
        if r.has_lines() && r.has_size() {
            if self.below(CONTAINER, 50)
                && bs
                    .iter()
                    .any(|p| p.k == "table" && p.upright() && depth(p.b) >= 0.08)
            {
                let geometry = if r.has_vector() {
                    Some(r.vector()?.1)
                } else {
                    None
                };
                self.add(
                    CONTAINER,
                    tables::integrity::risk(bs, r.size()?, r.lines()?, geometry),
                );
            }
            if self.below(CONTAINER, 35) && bs.iter().any(image::candidate) {
                self.add(CONTAINER, image::absorption(bs, r.size()?, r)?);
            }
            self.add(ORDER, gutter::risk(bs, r)?);
            source::note_lines(bs, r)?;
        }
        Ok(())
    }
}
#[derive(Default)]
pub(super) struct Context<'a> {
    pub index: usize,
    pub controls: &'a [Box4],
    pub diagnostics: &'a [Diagnostic],
    pub major: Option<&'a str>,
    pub skip_vector: bool,
    pub skip_grid: bool,
}
/// 对每页投影一次模型块，私有几何补充只用于当前页的碰撞判定。
pub(super) fn assess(
    raw: &[RawBlock],
    ctx: Context,
    source: Option<&dyn Evidence>,
    checks: &impl Checks,
) -> Result<PageLayoutAssessment> {
    let mut bs = project(raw);
    let mut domains = Domains::default();
    domains.model(&bs, &ctx, checks);
    if let Some(reader) = source {
        domains.source(&mut bs, reader, &ctx, checks)?
    }
    domains.add(COLLISION, overlap::dense(&bs));
    domains.add(COLLISION, nested::nested(&bs));
    domains.add(COLLISION, overlap::collision(&bs));
    domains.add(ORDER, grouping::loss(&bs, source)?);
    if domains.below(ORDER, 9) {
        let n = grouping::displaced(&bs);
        if n > 0 {
            domains.record(
                ORDER,
                (n, format!("远处编号脚注打断同源正文印刷行（{n} 分）")),
            )
        }
    }
    Ok(domains.finish())
}
/// 仅从单页原始块评估版面，无源文档或延迟读取，因此不会产生原生读取错误。
pub fn assess_layout_page(blocks: &[RawBlock]) -> PageLayoutAssessment {
    assess(blocks, Context::default(), None, &Native)
        .expect("model-only assessment has no source reads")
}
/// 在预测的临时字形和版面证据释放之前，按文档物理页顺序完成全部评估。
pub(crate) fn assessments(
    doc: &docvortex_pdf::PdfDocument,
    p: &model::Prediction,
) -> Result<Vec<PageLayoutAssessment>> {
    let mut out = Vec::with_capacity(p.evidence.len());
    for (index, (raw, page)) in p.pages.iter().zip(&p.evidence).enumerate() {
        let summary = page.vector_summary;
        let r = source::Page::new(doc, index, summary == Some((0, 0, 0)));
        let ctx = Context {
            index,
            controls: &page.program_controls,
            diagnostics: &p.diagnostics,
            major: p.major.get(index).and_then(Option::as_deref),
            skip_vector: summary.is_some_and(|(n, m, _)| n < 2 && m < 3),
            skip_grid: summary.is_some_and(|(n, m, _)| n < 7 && m < 6),
        };
        out.push(assess(raw, ctx, Some(&r), &Native)?)
    }
    Ok(out)
}

/// 分项判定与风险合成相互独立，汇总层始终使用相同的优先级和按需回读规则。
pub(super) trait Checks {
    /// 读取用于打分的模型风险族。
    fn factors(&self, bs: &[Block]) -> IndexMap<&str, Risk> {
        scored(bs)
    }
    /// 从物理行断点判断空间碎裂。
    fn spatial(&self, bs: &[Block]) -> Option<Risk> {
        spatial::fragmentation(bs)
    }
    /// 判断是否需要矢量证据。
    fn wants(&self, bs: &[Block]) -> bool {
        vector::wants(bs)
    }
    /// 结合原始图层与模型块检测视觉冲突。
    fn conflict(
        &self,
        bs: &[Block],
        size: Size,
        g: &Vectors,
        r: &dyn Evidence,
    ) -> Result<Option<(&str, String)>> {
        vector::conflict(bs, size, g, r)
    }
    /// 以原始行框复核容器归属。
    fn container(&self, bs: &[Block], size: Size, lines: &[Line], g: &Vectors) -> Option<Risk> {
        tables::container::risk(bs, size, lines, Some(g))
    }
}
struct Native;
impl Checks for Native {}
