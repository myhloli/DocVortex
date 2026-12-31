//! 按跨页支持度及归一化行宽拟合正文模型；栏内模型保留局部字重、间距和各样式占比。
use super::*;
use docvortex_core::statistics::{lane_gap, ordered_clusters};
use lines::Signature;
use page::Prepared;
use std::collections::BTreeSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Body {
    pub body_height: f64,
    pub body_weight: Option<f64>,
    pub regular_fonts: BTreeSet<Signature>,
    pub has_style_scale_repairs: bool,
}
#[derive(Debug, Clone)]
pub(crate) struct BodyStyle {
    pub body_height: f64,
    pub body_font: Option<Signature>,
    pub body_weight: Option<f64>,
    pub regular_gap: f64,
    pub style_support: BTreeMap<Signature, f64>,
    pub body_row_count: usize,
}
impl Item {
    /// 可靠字体即使有不同子集前缀也可属于同一常用正文字体。
    pub(crate) fn regular(&self, body: Option<&Body>) -> bool {
        if self.font_coverage < 0.5 {
            return false;
        }
        let Some(name) = self
            .font_signature
            .as_ref()
            .and_then(|(s, _)| lines::family(s))
        else {
            return false;
        };
        body.is_some_and(|b| {
            b.regular_fonts
                .iter()
                .any(|(s, _)| lines::family(s).as_ref() == Some(&name))
        })
    }
}
struct Sample<'a> {
    page: usize,
    h: f64,
    width: f64,
    font: Option<&'a Signature>,
    weight: Option<f64>,
}
#[derive(Default)]
struct Support {
    pages: HashSet<usize>,
    width: f64,
    weights: Vec<f64>,
}
/// 观测值缺失时保留未知，不把无字重的 PDF 当成细体。
pub(super) fn middle(items: impl Iterator<Item = f64>) -> Option<f64> {
    let xs = items.collect::<Vec<_>>();
    (!xs.is_empty()).then(|| median(xs))
}
/// 横跨多页的稳定高度簇优先于单页局部大字号，只有极稀疏文档才补入已认领的表格行。
pub(crate) fn body(pages: &[Prepared], canonical: bool) -> Option<Body> {
    let sparse = pages
        .iter()
        .flat_map(|p| &p.lines)
        .filter(|l| l.semantic_type.is_none())
        .take(7)
        .count()
        <= 6;
    let mut samples = vec![];
    for (n, p) in pages.iter().enumerate() {
        let extra = if sparse { p.table_body.as_slice() } else { &[] };
        for l in p
            .lines
            .iter()
            .chain(extra)
            .filter(|l| l.semantic_type.is_none())
        {
            let b = l.local(p.size);
            let w = p.size[usize::from(matches!(l.angle, 90 | 270))];
            let h = if canonical {
                l.canonical(b)
            } else {
                l.height(b)
            };
            let width = (b[2] - b[0]).max(0.) / w.max(0.1);
            if h > 0. && width > 0. {
                let font = l
                    .font_signature
                    .as_ref()
                    .filter(|_| l.font_coverage >= 0.75);
                samples.push(Sample {
                    page: n,
                    h,
                    width,
                    font,
                    weight: l.dominant_font_weight,
                });
            }
        }
    }
    if samples.is_empty() {
        return None;
    }
    let groups = ordered_clusters(samples.iter().map(|s| s.h).collect(), 0., 0.1, false)?;
    let mut eligible = groups
        .iter()
        .map(|g| {
            let support = g
                .iter()
                .map(|&i| samples[i].page)
                .collect::<HashSet<_>>()
                .len();
            let total = table::grid::sum(g.iter().map(|&i| samples[i].width));
            (g, (total, support, g.len()))
        })
        .collect::<Vec<_>>();
    if eligible.iter().any(|(_, (_, n, _))| *n >= 2) {
        eligible.retain(|(_, (_, n, _))| *n >= 2)
    }
    if pages.len() == 1 && samples.len() >= 6 && eligible.iter().any(|(g, _)| g.len() >= 3) {
        eligible.retain(|(g, _)| g.len() >= 3)
    }
    let group = eligible
        .into_iter()
        .rev()
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap())?
        .0;
    let h = median(group.iter().map(|&i| samples[i].h).collect());
    let near = samples.iter().filter(|s| (0.9..=1.1).contains(&(s.h / h)));
    let weight = middle(near.clone().filter_map(|s| s.weight));
    let mut fonts = BTreeMap::<&Signature, Support>::new();
    for s in near {
        if let Some(font) = s.font {
            let f = fonts.entry(font).or_default();
            f.pages.insert(s.page);
            f.width += s.width;
            f.weights.extend(s.weight)
        }
    }
    let regular_fonts = fonts
        .into_iter()
        .filter_map(|(font, f)| {
            let n = f.pages.len();
            if n < 3
                || f.width < 2.
                || f.width < 0.75 * n as f64
                || font.1 & ((1 << 6) | (1 << 18)) != 0
            {
                return None;
            }
            if let Some(w) = weight
                && !f.weights.is_empty()
                && median(f.weights) >= (w + 100.).max(1.15 * w)
            {
                return None;
            }
            Some(font.clone())
        })
        .collect();
    Some(Body {
        body_height: h.max(0.1),
        body_weight: weight,
        regular_fonts,
        has_style_scale_repairs: pages
            .iter()
            .flat_map(|p| &p.lines)
            .any(|l| l.style_scale_repaired),
    })
}
/// 仅保存坐标和原行下标，得到模型后仍可安全地原地修改行的语义。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Slot {
    pub i: usize,
    pub b: Box4,
    pub h: f64,
}
impl From<lines::Row<'_>> for Slot {
    /// 从已经转正的原始行保留有效高度。
    fn from(r: lines::Row) -> Self {
        Self {
            i: r.i,
            b: r.b,
            h: r.h,
        }
    }
}
impl Slot {
    /// 返回转正后的宽度。
    pub fn width(self) -> f64 {
        self.b[2] - self.b[0]
    }
    /// 恢复行的语义引用，几何仍取本次页面统计时的坐标。
    pub fn row(self, ls: &[Item]) -> lines::Row<'_> {
        lines::Row {
            i: self.i,
            line: &ls[self.i],
            b: self.b,
            h: self.h,
        }
    }
    /// 与相邻行之间的有效净空使用原有分式群规则。
    pub fn gap(self, next: Self, ls: &[Item]) -> f64 {
        self.row(ls).gap(next.row(ls))
    }
}
#[derive(Clone, Debug)]
pub(crate) struct Lane {
    pub left: f64,
    pub right: f64,
    pub span: bool,
    pub rows: Vec<Slot>,
}
impl From<lines::lanes::Lane<'_>> for Lane {
    /// 转为无借用的栏视图；标题判定途中可更新被多条规则选择的行。
    fn from(l: lines::lanes::Lane) -> Self {
        Self {
            left: l.left,
            right: l.right,
            span: l.span,
            rows: l.rows.into_iter().map(Slot::from).collect(),
        }
    }
}
impl Lane {
    /// 宽度下限用于防止竖线退化框导致除零。
    pub fn width(&self) -> f64 {
        (self.right - self.left).max(0.1)
    }
    /// 共享原生间距内核，保留对原始成员顺序的稳定排序。
    pub fn gaps(&mut self, ls: &[Item]) -> Result<(f64, f64)> {
        self.rows.sort_by(|a, b| a.row(ls).cmp(&b.row(ls)));
        lane_gap(
            self.rows.iter().map(|r| r.b).collect(),
            self.rows.iter().map(|r| r.h).collect(),
            self.rows
                .iter()
                .map(|r| ls[r.i].restored_inline_cluster)
                .collect(),
            self.rows
                .windows(2)
                .map(|w| {
                    let (a, b) = (&ls[w[0].i], &ls[w[1].i]);
                    a.visual_row_id == b.visual_row_id && (a.split_from_row || b.split_from_row)
                })
                .collect(),
        )
        .ok_or_else(|| invalid("native lane gap rejected normalized geometry"))
    }
    /// 栏内长行确定正文高度和字体，样式支持度对全部可用行按水平长度归一化。
    pub fn profile(&mut self, ls: &[Item]) -> Result<BodyStyle> {
        let free = self
            .rows
            .iter()
            .filter(|r| ls[r.i].semantic_type.is_none())
            .copied()
            .collect::<Vec<_>>();
        if free.is_empty() {
            return Ok(BodyStyle {
                body_height: 1.,
                body_font: None,
                body_weight: None,
                regular_gap: 0.35,
                style_support: BTreeMap::new(),
                body_row_count: 0,
            });
        }
        let mut body = free
            .iter()
            .filter(|r| r.width() >= 0.45 * self.width())
            .collect::<Vec<_>>();
        if body.is_empty() {
            body.extend(&free)
        }
        let members = body.iter().map(|r| r.i).collect::<HashSet<_>>();
        let h = median(body.iter().map(|r| r.h).collect());
        let mut total = 0.;
        let mut styles = BTreeMap::<Signature, f64>::new();
        let mut support = BTreeMap::<&Signature, (f64, usize)>::new();
        for (n, r) in free.iter().enumerate() {
            let l = &ls[r.i];
            if let Some(sig) = &l.font_signature
                && l.font_coverage >= 0.75
            {
                let w = r.width().max(0.1);
                *styles.entry(sig.clone()).or_default() += w;
                total += w;
                if members.contains(&r.i) && (0.75..=1.35).contains(&(r.h / h)) {
                    support.entry(sig).or_insert((0., n)).0 += w;
                }
            }
        }
        let font = support
            .into_iter()
            .max_by(|a, b| a.1.0.total_cmp(&b.1.0).then(b.1.1.cmp(&a.1.1)))
            .map(|(f, _)| f.clone());
        for value in styles.values_mut() {
            *value /= total
        }
        let weight = middle(body.iter().filter_map(|r| {
            let l = &ls[r.i];
            l.dominant_font_weight.filter(|_| {
                (font.is_none() || l.font_signature == font) && (0.75..=1.35).contains(&(r.h / h))
            })
        }));
        let regular_gap = self.gaps(ls)?.0;
        Ok(BodyStyle {
            body_height: h.max(0.1),
            body_font: font,
            body_weight: weight,
            regular_gap,
            style_support: styles,
            body_row_count: body.len(),
        })
    }
}
impl Lane {
    /// 两行之间横跨六成栏宽的分隔线构成硬边界。
    pub fn separates(&self, a: Box4, b: Box4, rules: &[regions::rules::Rule]) -> bool {
        b[1] > a[3]
            && rules.iter().any(|r| {
                r.orientation == Orientation::Horizontal
                    && (a[3]..=b[1]).contains(&r.y())
                    && (r.bbox[2].min(self.right) - r.bbox[0].max(self.left)).max(0.) / self.width()
                        >= 0.6
            })
    }
    /// 同类语义块按色差、显式标题带、间距和字体连接。已经确认的标题带可放宽字号和字体限制。
    pub fn connects(
        &self,
        a: lines::Row,
        b: lines::Row,
        regular: f64,
        tables: &[Box4],
        rules: &[regions::rules::Rule],
    ) -> bool {
        let (l, r) = (a.line, b.line);
        if l.dominant_rgb
            .zip(r.dominant_rgb)
            .is_some_and(|(c, d)| c.iter().zip(d).any(|(&x, y)| x.abs_diff(y) >= 48))
            || l.semantic_type != r.semantic_type
        {
            return false;
        }
        let paragraph = l.semantic_type.as_deref() == Some("paragraph_title");
        if paragraph
            && r.explicit_section_title
            && r.title_band_id.is_some()
            && r.title_band_id != l.title_band_id
            || lines::merge::crosses(l.bbox, r.bbox, tables)
            || self.separates(a.b, b.b, rules)
        {
            return false;
        }
        let em = a.h.max(b.h);
        let common = l.title_band_id.is_some() && l.title_band_id == r.title_band_id;
        let confirmed = common && l.structural_title && r.structural_title;
        let gap = a.gap(b);
        if em / a.h.min(b.h) > 1.35 && !confirmed
            || !(-0.25 * em..=(1.25 * em).max(regular + 0.75 * em)).contains(&gap)
            || paragraph && gap > 0.5 * em && !common
        {
            return false;
        }
        let conflict = l.font_signature.is_some()
            && r.font_signature.is_some()
            && l.font_coverage >= 0.75
            && r.font_coverage >= 0.75
            && l.font_signature != r.font_signature;
        let uncertain = l.semantic_type.as_deref() == Some("doc_title")
            && l.font_coverage.min(r.font_coverage) < 0.85
            && l.dominant_font_weight
                .zip(r.dominant_font_weight)
                .is_none_or(|(x, y)| (x - y).abs() < 100.);
        if conflict && !uncertain && !confirmed {
            return false;
        }
        (cx(a.b) - cx(b.b)).abs() <= 0.15 * self.width()
            || (a.b[0] - b.b[0]).abs() <= 0.75 * em
            || geo::axis_overlap(a.b, b.b, 0, true) >= 0.35
    }
}
