//! 将已经认领过表格、图像和公式的剩余原生行组装为文本块。来源编号跨栏保留。
use super::*;
use docvortex_common::content::text::{is_hyphen_at_line_end as hyphen, merge_text_line_contents};
use docvortex_core::text_pipeline::clean_pdf_text;
use lines::Signature;
use regions::rules::Rule;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use title::{Lane, Slot};
type Sources = BTreeSet<i64>;
type Groups = BTreeMap<i64, i64>;
const ITALIC: i32 = 1 << 6;
const REFERENCE: &str = r"^[［\[]\s*\d+\s*[］\]]";
const CAPTION: &str = r"(?i)^(?:图\s*[0-9０-９一二三四五六七八九十]|fig(?:ure)?\.?\s*[0-9])";
const FRONT: &str =
    r"(?i)^\s*(?:keywords?|key\s+words?|关键词|中图分类号|文献标识码|文章编号)\s*[:：]";
const LIST: &str = r"(?i)^\s*(?:[（(]\s*(?:\d+|[ivxlcdm]+)\s*[）)]|[①-⑳]|[•●▪])";
/// 同一行规则在多个阶段使用时复用编译结果。
macro_rules! pattern {
    ($name:ident) => {{
        static RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new($name).unwrap());
        &*RULE
    }};
}
/// 正文净空优先依据可靠的相邻基线，否则沿用分式和一般行框的距离。
fn body_gap(ls: &[Item], a: Slot, b: Slot) -> f64 {
    if let (Some(x), Some(y)) = (ls[a.i].baseline, ls[b.i].baseline)
        && (0.5 * a.h.min(b.h)..=3. * a.h.max(b.h)).contains(&(y - x))
    {
        return y - x - a.h;
    }
    a.gap(b, ls)
}
/// 取得框的水平中心。
fn cx(b: Box4) -> f64 {
    (b[0] + b[2]) / 2.
}
/// 取得框的垂直中心。
fn cy(b: Box4) -> f64 {
    (b[1] + b[3]) / 2.
}
/// 合并前先使用 PDF 统一清洗器丢弃空白行。
fn join<T: AsRef<str>>(texts: impl IntoIterator<Item = T>) -> String {
    merge_text_line_contents(
        texts
            .into_iter()
            .map(|t| clean_pdf_text(t.as_ref(), false, true))
            .filter(|s| !s.is_empty()),
    )
}
/// 检查样式位时保留无字体签名的未知状态。
fn italic(s: &Option<Signature>) -> bool {
    s.as_ref().is_some_and(|v| v.1 & ITALIC != 0)
}
/// 允许闭引号或右括号位于句末标点之后。
fn complete(s: &str) -> bool {
    re!(r#"[.!?。！？][\])’"']*$"#).is_match(s.trim_end())
}
/// 仅使用一栏中实际出现的行估计字高。
fn height(rows: &[Slot]) -> f64 {
    median(rows.iter().map(|r| r.h).collect())
}
/// 在分组期间所有成员都借用同一组输入，序号用于跨局部栏引用。
struct Band<'a> {
    ls: &'a [Item],
    lane: &'a Lane,
    gap: f64,
    mad: f64,
}
impl Band<'_> {
    /// 将局部行映射回源行，包括页内重复出现的行号。
    fn line(&self, s: Slot) -> &Item {
        &self.ls[s.i]
    }
    /// 连续遍历同栏内相邻行。
    fn pairs(&self) -> impl Iterator<Item = (Slot, Slot)> {
        self.lane.rows.windows(2).map(|w| (w[0], w[1]))
    }
}
mod edges;
pub(crate) use edges::bullets;

mod indent;
mod prose;
mod style;
use indent::Locals;
/// 从至少三个稳定基线步长检测被字体矩阵夸大的行高。
fn pitch(ls: &[Item], rows: &[Slot]) -> Option<f64> {
    if rows.len() < 4 {
        return None;
    }
    let mut baselines = vec![];
    let mut heights = vec![];
    for r in rows {
        let l = &ls[r.i];
        if l.angle == 0
            && let Some(b) = l.baseline
        {
            baselines.push(b);
            heights.push(l.effective_height);
        }
    }
    baselines.sort_by(f64::total_cmp);
    baselines.dedup();
    let steps = baselines
        .windows(2)
        .map(|w| w[1] - w[0])
        .filter(|&d| d > 1.)
        .collect::<Vec<_>>();
    if steps.len() < 3 {
        return None;
    }
    let p = median(steps.clone());
    (median(heights) > 1.25 * p
        && steps.iter().filter(|&&s| (s - p).abs() < 0.1 * p).count() as f64
            >= 0.65 * steps.len() as f64)
        .then_some(p)
}
pub(crate) struct Environment<'a> {
    pub size: Size,
    pub angle: i32,
    pub tables: &'a [Box4],
    pub axes: &'a [Rule],
    pub visuals: &'a [Box4],
    pub page_height: f64,
    pub page_index: Option<usize>,
    pub bullets: &'a Sources,
}
#[derive(Default)]
pub(crate) struct Breaks {
    pub structured: Sources,
    pub protected: Sources,
    pub explicit: Sources,
    pub rule: Sources,
    pub hanging: Groups,
    pub local: Locals,
}
impl Band<'_> {
    /// 先累计不可跨越的来源，再保留较弱的结构判断供后续组件合并复核。
    fn boundaries(&self, e: &Environment) -> Breaks {
        let mut out = Breaks {
            local: self.locals(),
            protected: e.bullets.clone(),
            ..Default::default()
        };
        let rows = self
            .lane
            .rows
            .iter()
            .copied()
            .filter(|&r| self.line(r).semantic_type.is_none())
            .collect::<Vec<_>>();
        self.structured(&mut out.structured);
        self.isolated(&rows, &mut out.structured);
        self.centered(&rows, e.visuals, e.page_height, &mut out.protected);
        self.typography(&rows, &mut out.protected);
        self.math_edges(&rows, &mut out.protected);
        self.captions(&mut out.protected);
        self.quotes(&mut out.protected);
        out.protected.extend(self.marginal(e.page_height));
        if e.page_index == Some(0) {
            out.protected.extend(
                rows.iter()
                    .filter(|&&r| {
                        r.b[1] <= 0.65 * e.page_height
                            && pattern!(FRONT).is_match(&self.line(r).text)
                    })
                    .map(|&r| self.line(r).source_index),
            );
        }
        self.explicit(&rows, &mut out.explicit);
        self.prose(&mut out.explicit);
        self.chinese(&mut out.explicit);
        self.entries(&mut out.explicit);
        let step = pitch(self.ls, &self.lane.rows);
        for (a, b) in self.pairs() {
            let (p, q) = (self.line(a), self.line(b));
            if p.paragraph_terminal && p.text.ends_with('▲') && q.visual_row_id != p.visual_row_id
                || step.is_some_and(|s| {
                    p.baseline
                        .zip(q.baseline)
                        .is_some_and(|(x, y)| y - x > 1.6 * s)
                }) && p.edge_fonts.1.is_some()
                    && !italic(&p.edge_fonts.1)
                    && italic(&q.edge_fonts.0)
            {
                out.explicit.insert(q.source_index);
            }
            if p.semantic_type == q.semantic_type {
                let ink =
                    |l: &Item, s: Slot| l.ink_bbox.map_or(s.b, |b| geo::rotate(b, e.size, e.angle));
                if out
                    .local
                    .get(q)
                    .unwrap_or(self.lane)
                    .separates(ink(p, a), ink(q, b), e.axes)
                {
                    out.rule.insert(q.source_index);
                }
            }
        }
        out.protected.extend(&out.explicit);
        out.protected.extend(&out.rule);
        out.structured.extend(&out.protected);
        out.hanging = self.hanging(e.tables, e.axes);
        out
    }
}
/// 单独检查全栏或指定相邻两行的基线间距。序号仅由采集时的对象身份确定。
#[cfg(feature = "validation")]
pub(crate) fn inspect_pitch(
    ls: &[Item],
    mut lane: Lane,
    local: Option<[usize; 2]>,
) -> Result<Option<f64>> {
    let Some([a, b]) = local else {
        return Ok(pitch(ls, &lane.rows));
    };
    let (left, right) = (lane.rows[a], lane.rows[b]);
    let (gap, mad) = lane.gaps(ls)?;
    let band = Band {
        ls,
        lane: &lane,
        gap,
        mad,
    };
    Ok(band.local_pitch(left, right))
}
/// 单独验收各类边界，保持分栏成员及其真实顺序。
#[cfg(feature = "validation")]
pub(crate) fn inspect(ls: &[Item], mut lane: Lane, e: &Environment) -> Result<Value> {
    let (gap, mad) = lane.gaps(ls)?;
    let b = Band {
        ls,
        lane: &lane,
        gap,
        mad,
    }
    .boundaries(e);
    let lanes = b
        .local
        .index
        .iter()
        .map(|(&i, &n)| {
            let l = &b.local.lanes[n];
            (
                i,
                (
                    l.left,
                    l.right,
                    l.rows
                        .iter()
                        .map(|r| ls[r.i].source_index)
                        .collect::<Vec<_>>(),
                ),
            )
        })
        .collect::<BTreeMap<_, _>>();
    Ok(
        json!({"structured":b.structured,"protected":b.protected,"explicit":b.explicit,"rule":b.rule,"hanging":b.hanging,"lanes":lanes}),
    )
}

pub(crate) mod connect;
pub(crate) mod footnotes;
/// 存储可回溯至视觉行的编号及行内数学区域；组装后的脚注已不需要整行副本。
fn membership(v: &mut Value, members: &[&Item]) {
    v["_visual_row_ids"] = json!(
        members
            .iter()
            .filter_map(|l| l.visual_row_id)
            .collect::<BTreeSet<_>>()
    );
    v["_single_run_row_id"] = json!(if members.len() == 1 && members[0].split_from_row {
        members[0].visual_row_id
    } else {
        None
    });
    v["_inline_math_regions"] = json!(
        members
            .iter()
            .flat_map(|l| l.inline_math_regions.iter())
            .collect::<Vec<_>>()
    );
}
impl Assembled {
    /// 无来源行的固定块、表格、图像和脚注仍保留各自的字形区间。
    pub(crate) fn plain(value: Value) -> Self {
        Self {
            value,
            members: vec![],
        }
    }
    /// 页内绝对坐标，尚未按千分位归一化。
    pub(crate) fn bbox(&self) -> Box4 {
        graphics::bbox(&self.value)
    }
    /// 读取语义类型，未声明时保留空值。
    pub(crate) fn kind(&self) -> &str {
        self.value["type"].as_str().unwrap_or("")
    }
    /// 取组装阶段未应用行内样式的文本。
    pub(crate) fn text(&self) -> &str {
        self.value["content"].as_str().unwrap_or("")
    }
    /// 未声明方向的正文采用水平排列。
    pub(crate) fn angle(&self) -> i32 {
        self.value["angle"].as_i64().unwrap_or(0) as i32
    }
    /// 判断元数据布尔标识，缺失视为未标记。
    pub(crate) fn flag(&self, key: &str) -> bool {
        self.value[key] == true
    }
}

mod build;
mod math;
pub(crate) mod merge;
mod spatial;
mod tails;
pub(crate) use build::Options;
/// 先单独保留已确定的引用组，其余组件按类型执行块级合并。
pub(crate) fn build(ls: &[Item], size: Size, mut opts: Options) -> Result<Vec<Assembled>> {
    let input = build::components(ls, size, &mut opts)?;
    let (mut grouped, blocks): (Vec<_>, Vec<_>) = input
        .into_iter()
        .partition(|b| !b.value["_reference_group"].is_null());
    let blocks = spatial::prefixes(blocks, size);
    let blocks = spatial::spatial(blocks, size);
    let blocks = tails::introductions(blocks);
    let blocks = tails::unterminated(blocks);
    let blocks = spatial::overlaps(blocks, size);
    grouped.extend(math::fragments(blocks, size, opts.equations));
    Ok(grouped)
}
pub(crate) use merge::bounds;
pub(crate) mod captions;
pub(crate) mod headings;
pub(crate) mod lists;
pub(crate) mod members;

/// 递归收集容器及子块携带的字形区间，跳过非块的行内样式片段。
fn block_ranges(v: &Value, ranges: &mut Vec<[usize; 2]>) {
    if let Some(items) = v["_layout_glyph_ranges"].as_array() {
        ranges.extend(
            items
                .iter()
                .filter_map(|r| Some([r[0].as_u64()? as usize, r[1].as_u64()? as usize])),
        );
    }
    if let Some(children) = v["content"].as_array() {
        for child in children.iter().filter(|v| v.get("bbox").is_some()) {
            block_ranges(child, ranges)
        }
    }
}
impl Assembled {
    /// 聚合原始块、子块和内存中来源行的字形身份；普通输出不需要保留诊断字段。
    pub(crate) fn glyphs(&self) -> Vec<[usize; 2]> {
        let mut ranges = vec![];
        block_ranges(&self.value, &mut ranges);
        lines::combined(ranges, &self.members)
    }
    /// 所有组件合并完成后再选择修复框，行框和块框必须同时换到新坐标。
    pub(crate) fn tighten(&mut self, size: Size) {
        let angle = self.direction();
        let data = self.value.as_object_mut().unwrap();
        let mut candidate = data
            .remove("_tight_output_bbox")
            .as_ref()
            .and_then(bounds)
            .and_then(|b| geo::normalize(Some(b), false));
        let output = data.remove("_local_output_line_bboxes");
        let repaired = data.remove("_output_bbox_repaired");
        if repaired == Some(json!(true))
            && let Some(Value::Array(items)) = output
            && !items.is_empty()
            && let Some(rows) = items
                .iter()
                .map(|v| geo::normalize(bounds(v), false))
                .collect::<Option<Vec<_>>>()
        {
            candidate = union(rows.iter().map(|&r| geo::inverse(r, size, angle)));
            data.insert("_local_line_bboxes".into(), json!(rows));
        }
        if let Some(b) = geo::clip(candidate, size) {
            self.value["bbox"] = json!(b);
        }
    }
    /// 以局部顶边和左缘定位第一行，缺少行框时使用整个块的旋转框。
    pub(crate) fn first_local(&self, size: Size, angle: i32) -> Option<Box4> {
        self.local_rows()
            .filter_map(|b| geo::normalize(Some(b), false))
            .min_by(|a, b| a[1].total_cmp(&b[1]).then_with(|| a[0].total_cmp(&b[0])))
            .or_else(|| {
                geo::normalize(bounds(&self.value["bbox"]), false)
                    .map(|b| geo::rotate(b, size, angle))
            })
    }
}

/// 直接回放原始栏级回归，分别核对段首、缩进、页眉和题注的全部成员。
#[cfg(feature = "validation")]
pub(crate) fn observed_breaks(
    ls: &[Item],
    lane: &Lane,
    [gap, mad]: [f64; 2],
    detector: &str,
    page_height: Option<f64>,
) -> BTreeSet<i64> {
    let band = Band { ls, lane, gap, mad };
    let mut out = BTreeSet::new();
    match detector {
        "cjk_entries" => band.entries(&mut out),
        "cjk_prose" => band.chinese(&mut out),
        "italic_quote_to_body" => band.quotes(&mut out),
        "caption_to_body" => band.captions(&mut out),
        "top_marginal_text" => out.extend(band.marginal(page_height.unwrap())),
        "prose_paragraph" => band.prose(&mut out),
        "leading_typography_reset" => {
            let rows = lane
                .rows
                .iter()
                .copied()
                .filter(|&r| band.line(r).semantic_type.is_none())
                .collect::<Vec<_>>();
            band.typography(&rows, &mut out);
        }
        other => panic!("未知分段检测器 {other}"),
    }
    out
}
