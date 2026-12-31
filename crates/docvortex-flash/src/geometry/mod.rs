//! 全文原生字形诊断。原始框、墨迹、基线和布局框分开存储，横向和纵向修复分阶段应用。
use super::*;
use docvortex_core::{
    geometry_lines::{World, summarize},
    geometry_risk::{Risk, quantile},
    geometry_runs::Sample,
    geometry_style::{Document, Prepared, reports},
};
use indexmap::IndexSet;
use serde_json::{Value, json};
mod horizontal;
mod vertical;
#[cfg(feature = "validation")]
pub(crate) use vertical::offsets;
mod local;
type Key = (i64, i64);
type Address = (usize, usize);
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Run(String, i64, i32, i32, i32, &'static str);
impl Run {
    /// 投影字体族、四分之一字号、标志、字重、角度和文字类别。
    fn value(&self) -> Value {
        json!([self.0, self.1 as f64 / 4., self.2, self.3, self.4, self.5])
    }
    /// 忽略文字类别比较字体样式，供稀疏符号借用同风格字距。
    fn same(&self, other: &Run) -> bool {
        self.0 == other.0
            && self.1 == other.1
            && self.2 == other.2
            && self.3 == other.3
            && self.4 == other.4
    }
}
#[derive(Serialize)]
pub(crate) struct CharRepair {
    pub source_bbox: Box4,
    pub tight_bbox: Box4,
    pub origin: Size,
    pub layout_bbox: Box4,
    advance: Option<f64>,
    em_height: f64,
    x_state: &'static str,
    y_state: &'static str,
    confidence: f64,
}
#[derive(Serialize, Clone, Default)]
struct Repair {
    source_bbox: Box4,
    layout_bbox: Box4,
    ink_bbox: Option<Box4>,
    baseline: Option<f64>,
    em_height: f64,
    state: &'static str,
    confidence: f64,
    split_y_candidate: bool,
    repaired_char_count: usize,
    y_intrusion_ratio: f64,
    run_key: Value,
}
#[derive(Default)]
pub(crate) struct Plan {
    pub chars: BTreeMap<Address, CharRepair>,
    lines: BTreeMap<Key, Repair>,
    scales: HashMap<Key, f64>,
    local: HashSet<Key>,
    ink: HashMap<Key, Box4>,
    baselines: HashMap<Key, f64>,
    inflated: Vec<Run>,
    diagnostics: Vec<Value>,
}
pub(crate) struct Page<'a> {
    pub lines: &'a [Item],
    pub g: &'a PdfPageTextGeometry,
    pub size: Size,
}
impl<'a> From<&'a Source> for Page<'a> {
    /// 同一份原始侧表用于风险评估和布局修复。
    fn from(p: &'a Source) -> Self {
        Self {
            lines: &p.lines,
            g: &p.snap.geometry,
            size: p.size,
        }
    }
}
/// 字体族归一到稳定名称，空名称统一使用未知识别符。
fn family(name: &str) -> String {
    lines::family(name).unwrap_or_else(|| "<unknown>".into())
}
/// 同一字符对象允许存在多标量连字，以首个标量确定文字类别。
fn script(t: &str) -> &'static str {
    if !t.is_empty() && t.bytes().all(|b| b.is_ascii_alphabetic()) {
        return "latin";
    }
    if !t.is_empty() && t.chars().all(ucd::is_digit) {
        return "digit";
    }
    let Some(c) = t.chars().next() else {
        return "other";
    };
    if matches!(c as u32,13312..=40959|63744..=64255|12352..=12543|44032..=55215) {
        return "cjk";
    }
    match ucd::category(c).as_bytes()[0] {
        b'L' => "letter",
        b'N' => "number",
        _ => "other",
    }
}
/// 只有可打印字母与数字字形可作为锚点。
fn anchor(t: &str) -> bool {
    t.chars()
        .next()
        .is_some_and(|c| matches!(ucd::category(c).as_bytes()[0], b'L' | b'N'))
        && t.chars().all(ucd::is_printable)
}
#[derive(Default)]
struct Runs<'a> {
    keys: IndexSet<Run>,
    fonts: HashMap<(&'a str, i64, i32, i32, i32, &'static str), usize>,
}
impl<'a> Runs<'a> {
    /// 以字体原始属性先查页内缓存，编号按归一化后的字体记录首次出现顺序分配。
    fn id(&mut self, c: &'a Char, angle: i32) -> usize {
        let f = &c.font;
        let key = (
            f.name.as_str(),
            (f.size * 4.).round_ties_even() as i64,
            f.flags,
            (f.weight as f64 / 100.).round_ties_even() as i32 * 100,
            angle,
            script(&c.text),
        );
        *self.fonts.entry(key).or_insert_with(|| {
            self.keys
                .insert_full(Run(family(key.0), key.1, key.2, key.3, key.4, key.5))
                .0
        })
    }
    /// 按字体族分组，不同脚本和字号可利用同族字距统计。
    fn families(&self) -> Vec<usize> {
        let mut ids = IndexSet::new();
        self.keys
            .iter()
            .map(|key| ids.insert_full(&key.0).0)
            .collect()
    }
}
/// 选取当前字形本体和同索引侧表，转正并同时保留原页坐标。
fn positions(
    line: &Item,
    p: &Page,
    anchors: bool,
) -> impl Iterator<Item = (usize, geo::PreparedRow)> {
    let mut ids = vec![];
    let mut rows = vec![];
    for (i, c) in line.chars.iter().enumerate() {
        if c.text.is_empty()
            || if anchors {
                !anchor(&c.text)
            } else {
                !lines::printable(&c.text)
            }
        {
            continue;
        }
        ids.push(i);
        let k = &c.char_idx;
        rows.push((
            Some(c.bbox.0),
            p.g.loose_bboxes.get(k).copied(),
            p.g.tight_bboxes.get(k).copied(),
            p.g.origins.get(k).copied(),
            c.rotation,
        ))
    }
    ids.into_iter()
        .zip(geo::source_rows(rows, p.size, line.angle))
        .filter_map(|(i, v)| Some((i, v?)))
}
/// 先只使用锚点估算风险，正常文档无需保留全量布局样本。
fn risk(pages: &[Page]) -> Result<(bool, bool)> {
    let mut state = Risk::default();
    let mut runs = Runs::default();
    for (n, p) in pages.iter().enumerate() {
        for l in p.lines {
            let skip = l.angle != 0
                || l.formula_candidate_only
                || l.restored_inline_cluster
                || l.compact_formula_cluster;
            let entries = positions(l, p, true)
                .map(|(i, v)| {
                    let c = &l.chars[i];
                    (runs.id(c, l.angle), v.3, v.4, v.5, c.font.size)
                })
                .collect();
            if state
                .add_line(n, l.source_index, l.effective_height, skip, entries)
                .ok_or_else(|| invalid("native geometry risk rejected normalized samples"))?
            {
                return Ok((true, false));
            }
        }
    }
    Ok(state.finish())
}
struct Frame<'a> {
    page: usize,
    line: &'a Item,
    c: &'a Char,
    source: Box4,
    tight: Box4,
    origin: Size,
}
struct Layout<'a> {
    p: Prepared,
    frames: Vec<Frame<'a>>,
    keys: IndexSet<Run>,
    sizes: Vec<Size>,
}
impl Layout<'_> {
    /// 用文档内稳定的页号和原始字符序号定位修复。
    fn address(&self, i: usize) -> Address {
        let f = &self.frames[i];
        (f.page, f.c.char_idx)
    }
    /// 原生行号随拆行和视觉排序保持不变。
    fn key(&self, i: usize) -> Key {
        let f = &self.frames[i];
        (f.page as i64, f.line.source_index)
    }
    /// 查找对应的字体样式键。
    fn run(&self, i: usize) -> &Run {
        &self.keys[self.p.samples[i].run]
    }
}
/// 原始坐标、局部坐标、样式和候选风险一次构建，布局分支保留字形原件引用。
fn prepare<'a>(pages: &[Page<'a>], layout: bool) -> Result<Layout<'a>> {
    let mut runs = Runs::default();
    let mut doc = Document::default();
    let mut frames = vec![];
    let mut legacy = vec![];
    for (n, p) in pages.iter().enumerate() {
        for l in p.lines {
            let mut records = vec![];
            for (i, v) in positions(l, p, false) {
                let c = &l.chars[i];
                if layout {
                    frames.push(Frame {
                        page: n,
                        line: l,
                        c,
                        source: v.0,
                        tight: v.1,
                        origin: v.2,
                    });
                    legacy.push((Some(c.bbox.0), p.size, l.angle));
                }
                records.push(Sample {
                    run: runs.id(c, l.angle),
                    position: i as i64,
                    source: v.3,
                    tight: v.4,
                    origin: v.5,
                    size: c.font.size,
                    anchor: anchor(&c.text),
                });
            }
            doc.append(n as i64, l.source_index, l.effective_height, records);
        }
    }
    let p = doc
        .prepare(&runs.families(), layout.then_some(legacy))
        .ok_or_else(|| invalid("native geometry rejected layout metrics"))?;
    for (f, b) in frames.iter_mut().zip(&p.restored) {
        if let Some(b) = b {
            f.source = *b
        }
    }
    Ok(Layout {
        p,
        frames,
        keys: runs.keys,
        sizes: pages.iter().map(|p| p.size).collect(),
    })
}
impl Plan {
    /// 当文档中存在异常膨胀字形时，为后续公式校准保留一份压缩前的文本。
    pub(crate) fn anomaly(&self) -> bool {
        !self.inflated.is_empty()
    }
    /// 风险为零时保留身份几何。只出现字体膨胀时计算样式，不侵入行布局。
    pub(crate) fn build(pages: &[Page]) -> Result<Self> {
        let plan = Self::default();
        if !pages
            .iter()
            .any(|p| !p.g.tight_bboxes.is_empty() && !p.g.origins.is_empty())
        {
            return Ok(plan);
        }
        let (layout, style) = risk(pages)?;
        if !(layout || style) {
            return Ok(plan);
        }
        Self::measure(pages, layout)
    }
    /// 在已确认需要详细分析的情况下计算几何和字体段统计。
    pub(crate) fn measure(pages: &[Page], layout: bool) -> Result<Self> {
        let mut plan = Self::default();
        let x = prepare(pages, layout)?;
        let p = &x.p;
        plan.inflated = p
            .style
            .inflated
            .iter()
            .map(|&i| x.keys[i].clone())
            .collect();
        plan.scales
            .extend(p.style.scales.iter().map(|&(i, v)| (p.line_keys[i], v)));
        let mut rows = reports(&p.runs, &p.style);
        rows.sort_by_key(|r| &x.keys[r.0]);
        plan.diagnostics=rows.into_iter().map(|(i,count,pairs,ratio,p90,large,overlap,strong,sibling,style)|json!({
   "run_key":x.keys[i].value(),"sample_count":count,"reliable_pair_count":pairs,
   "median_ratio":ratio,"p90_ratio":p90,"ratio_gt_1_35_share":large,"next_tight_overlap_share":overlap,
   "strong_x_bad":strong,"sibling_x_bad":sibling,"style_y_bad":style
  })).collect();
        if !layout {
            return Ok(plan);
        }
        let world = x
            .frames
            .iter()
            .map(|f| {
                let l = f.line;
                let canonical = !l.formula_candidate_only && !l.compact_formula_cluster;
                World {
                    tight: f.tight,
                    canonical,
                    y_eligible: canonical && l.angle == 0 && !l.restored_inline_cluster,
                }
            })
            .collect::<Vec<_>>();
        let (ink, baselines, y) = summarize(p, &world, true)
            .ok_or_else(|| invalid("native geometry rejected layout metrics"))?;
        plan.ink.extend(ink);
        plan.baselines.extend(baselines);
        if p.runs.iter().any(|r| r.strong || r.sibling) {
            horizontal::repair(&x, &mut plan);
        }
        if y {
            vertical::repair(&x, &mut plan);
            local::repair(&x, &mut plan)
        }
        Ok(plan)
    }
    /// 判断行内字体是否直接受跨页字号校正影响。
    fn affected(&self, l: &Item) -> bool {
        if self.inflated.is_empty() || l.em_height <= 0. {
            return false;
        }
        let Some((name, flags)) = &l.font_signature else {
            return false;
        };
        let family = family(name);
        let size = (l.em_height * 4.).round_ties_even() as i64;
        self.inflated
            .iter()
            .any(|r| r.0 == family && r.1.abs_diff(size) <= 1 && r.2 == *flags && r.4 == l.angle)
    }
    /// 分两次应用。常规纵向修复延后到表格和图形认领结束，局部极端异常例外。
    pub(crate) fn apply(&self, n: usize, lines: &mut [Item], trim: bool) {
        for l in lines {
            let k = (n as i64, l.source_index);
            let local = self.local.contains(&k);
            if let Some(v) = self.ink.get(&k) {
                l.ink_bbox = Some(*v)
            }
            if let Some(v) = self.baselines.get(&k) {
                l.baseline = Some(*v)
            }
            let scale = self.scales.get(&k).copied();
            if let Some(v) = scale {
                l.em_height = v
            }
            l.style_scale_repaired = local || self.affected(l);
            let Some(r) = self.lines.get(&k) else {
                continue;
            };
            let vertical = matches!(r.state, "trim_y" | "repair_xy");
            let (state, b) = if vertical && !trim && !local {
                if r.state == "trim_y" {
                    continue;
                }
                (
                    "repair_x",
                    [
                        r.layout_bbox[0],
                        r.source_bbox[1],
                        r.layout_bbox[2],
                        r.source_bbox[3],
                    ],
                )
            } else {
                (r.state, r.layout_bbox)
            };
            l.source_bbox = Some(r.source_bbox);
            l.ink_bbox = r.ink_bbox;
            l.baseline = r.baseline.or(l.baseline);
            l.geometry_state = state.into();
            l.geometry_confidence = r.confidence;
            l.split_y_candidate = r.split_y_candidate;
            l.bbox = b;
            l.em_height = scale.unwrap_or(r.em_height);
            if (trim || local) && vertical {
                l.effective_height = r.em_height
            }
        }
    }
    /// 按原件页号与索引稳定排序，省略无需解释的健康行。
    #[cfg(feature = "validation")]
    pub(crate) fn diagnostics(&self) -> Value {
        let chars = self
            .chars
            .iter()
            .map(|(&(page, i), c)| {
                let mut v = json!(c);
                v["page_index"] = page.into();
                v["char_idx"] = i.into();
                v
            })
            .collect::<Vec<_>>();
        let lines = self
            .lines
            .iter()
            .filter(|(_, v)| v.state != "healthy" || v.split_y_candidate)
            .map(|(&(page, i), l)| {
                let mut v = json!(l);
                v["page_index"] = page.into();
                v["source_index"] = i.into();
                v
            })
            .collect::<Vec<_>>();
        json!({"document_style_anomaly":!self.inflated.is_empty(),"run_diagnostics":self.diagnostics,"char_repairs":chars,"line_repairs":lines})
    }
}
/// 局部字形宽度。
fn width(b: Box4) -> f64 {
    b[2] - b[0]
}
/// 局部字形高度。
fn height(b: Box4) -> f64 {
    b[3] - b[1]
}
/// 选取出现次数最多的字体段，平票保留第一次出现的键。
fn dominant(x: &Layout, ids: &[usize]) -> usize {
    let mut counts = indexmap::IndexMap::new();
    for &i in ids {
        *counts.entry(x.p.samples[i].run).or_insert(0usize) += 1
    }
    counts
        .into_iter()
        .rev()
        .max_by_key(|&(_, count)| count)
        .unwrap()
        .0
}
impl Plan {
    /// 表格物化只读取本页纵向异常字符，普通字形保持原始侧表。
    pub(crate) fn table_calibration(&self, page: usize) -> BTreeMap<usize, Box4> {
        if self.local.is_empty() {
            return BTreeMap::new();
        }
        self.chars
            .range((page, 0)..=(page, usize::MAX))
            .filter(|(_, c)| c.y_state == "abnormal")
            .map(|(&(_, i), c)| (i, c.layout_bbox))
            .collect()
    }
}

#[cfg(feature = "validation")]
mod replay;
#[cfg(feature = "validation")]
pub(crate) use replay::local_metrics;
