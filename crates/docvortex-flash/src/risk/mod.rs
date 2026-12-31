//! 版面质量证据独立于模型输出。几何使用模型的归一化框，只有查询源行和矢量时还原为点。
use super::*;
use assembly::merge::{bounds, depth, width};
use docvortex_common::content::spans::inline_span_plain_text;
use docvortex_schema::RawBlock;
use serde_json::Value;
use std::borrow::Cow;
type Risk = (u32, String);
/// 同页结构保留原始数组下标，缺框的文字仍可凭行框参与断段检查。
struct Block<'a> {
    i: usize,
    raw: &'a RawBlock,
    k: &'a str,
    b: Box4,
    valid: bool,
    a: i32,
    lines: Vec<Box4>,
    text: Cow<'a, str>,
}
/// 只合并直接的文本子项，不把链接内部嵌套列表误当成表格或数字单元格。
fn text(v: &Value) -> Cow<'_, str> {
    match v {
        Value::String(s) => Cow::Borrowed(s),
        Value::Array(items) => {
            Cow::Owned(items.iter().filter_map(|v| v["content"].as_str()).collect())
        }
        _ => Cow::Borrowed(""),
    }
}
impl<'a> Block<'a> {
    /// 保留原始成员，将各项评估共用的坐标和单层文本提前计算一次。
    fn new(i: usize, raw: &'a RawBlock) -> Self {
        let bbox = geo::normalize(raw.get("bbox").and_then(bounds), true);
        let lines = raw
            .get("lines")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| geo::normalize(bounds(&v["bbox"]), true))
            .collect();
        let k = raw.get("type").and_then(Value::as_str).unwrap_or("");
        let a = raw.get("angle").and_then(Value::as_f64).unwrap_or(0.) as i32;
        Self {
            i,
            raw,
            k,
            b: bbox.unwrap_or_default(),
            valid: bbox.is_some(),
            a,
            lines,
            text: text(raw.get("content").unwrap_or(&Value::Null)),
        }
    }
    /// 一部分语义规则需要展开链接中的行内文字。
    fn plain(&self) -> Cow<'_, str> {
        if let Some(items) = self.raw.get("content").and_then(Value::as_array) {
            Cow::Owned(inline_span_plain_text(items))
        } else {
            Cow::Borrowed(&self.text)
        }
    }
    /// 只对正向、可定位且已知类型的模型块使用横排版面规则。
    fn upright(&self) -> bool {
        self.valid && self.a == 0 && !self.k.is_empty()
    }
    /// 位于页面中段的脚注参与正文冲突判定。
    fn collision(&self) -> &str {
        if self.k == "page_footnote" && self.valid && self.b[1] >= 0.15 && self.b[3] <= 0.85 {
            "text"
        } else {
            self.k
        }
    }
}
/// 一次投影所有块，保持原页下标与邻接关系。
fn project(raw: &[RawBlock]) -> Vec<Block<'_>> {
    raw.iter()
        .enumerate()
        .map(|(i, b)| Block::new(i, b))
        .collect()
}
/// 规范化区域的公开诊断使用三个小数位。
fn region([x, y, r, b]: Box4) -> String {
    format!("[{x:0.3}, {y:0.3}, {r:0.3}, {b:0.3}]")
}
/// 只在满行后短续行同时具有相邻行距和段首缩进证据时报告断段异常。
fn paragraph(bs: &[Block]) -> Option<Risk> {
    let mut previous = None::<Size>;
    let mut first = None;
    for [p, q] in bs.array_windows::<2>() {
        if p.k != "text" || q.k != "text" || p.a != 0 || q.a != 0 {
            continue;
        }
        let (Some(&last), &[tail, start, ..]) = (p.lines.last(), q.lines.as_slice()) else {
            continue;
        };
        let w = last[2].max(start[2]) - tail[0];
        if w <= 0.
            || !(0.025 * w..=0.18 * w).contains(&(last[0] - tail[0]))
            || (last[0] - start[0]).abs() > 0.02 * w
            || (last[2] - start[2]).abs() > 0.1 * w
            || tail[2] > last[2].min(start[2]) - 0.18 * w
        {
            continue;
        }
        let h = depth(last);
        let step = tail[1] - last[1];
        if step <= 0.
            || !(0.7 * h..=2.6 * h).contains(&step)
            || !(0.7 * step..=1.4 * step).contains(&(start[1] - tail[1]))
        {
            continue;
        }
        let text = p.plain();
        let s = text.trim_end_matches(ucd::is_space);
        if s.is_empty()
            || s.ends_with([
                '.', '。', '!', '！', '?', '？', ':', '：', ';', '；', '”', '»',
            ])
        {
            continue;
        }
        let y = tail[1] * 100.;
        if previous.is_some_and(|[x, r]| (last[0] - x).abs().max((last[2] - r).abs()) <= 0.04 * w) {
            return Some((
                60,
                format!("同栏至少两处满行中断，短续行并入下段，第二处位于页高 {y:0.1}%"),
            ));
        }
        previous = Some([last[0], last[2]]);
        first.get_or_insert_with(|| format!("满行中断且短续行并入下段，位于页高 {y:0.1}%"));
    }
    first.map(|s| (30, s))
}
/// 独立公式若处于语句和闭括号之间，并且确实覆盖源代码控制行，视为程序被错误截断。
fn program(bs: &[Block], controls: &[Box4]) -> Option<String> {
    if controls.is_empty() {
        return None;
    }
    let mut starts = vec![];
    let mut ends = vec![];
    for v in bs
        .iter()
        .filter(|p| p.upright() && matches!(p.k, "text" | "paragraph_title" | "doc_title"))
    {
        let text = v.plain();
        let t = text.trim_matches(ucd::is_space);
        if t.chars().count() < 900 && !t.starts_with("//") && diagnostics::statement(t) {
            starts.push(v.b);
            ends.push(v.b)
        } else if re!(r"^[}\]);\s]+$").is_match(t) {
            ends.push(v.b)
        }
    }
    for b in bs
        .iter()
        .filter(|p| p.k == "equation" && p.upright())
        .map(|v| v.b)
    {
        if starts.iter().any(|&p| {
            p[1] < b[1] && (p[3] - b[1]).abs() <= 0.06 && geo::axis_overlap(p, b, 0, true) >= 0.5
        }) && ends.iter().any(|&p| {
            p[1] >= b[1] && (p[1] - b[3]).abs() <= 0.06 && geo::axis_overlap(p, b, 0, true) >= 0.4
        }) && controls.iter().any(|&c| geo::overlap(c, b, false) >= 0.75)
        {
            return Some(format!(
                "公式裁片包含源程序控制行，且前后为分离的程序语句或闭括号，区域 {}",
                region(b)
            ));
        }
    }
    None
}

#[cfg(feature = "validation")]
pub(crate) use replay::direct;
mod tables;

mod assets;
mod factors;
mod margins;
type Located<'a> = [&'a Block<'a>];
type Factors = indexmap::IndexMap<&'static str, Risk>;
/// 块或行在水平方向上真正的空隙，重叠不计入间隔。
fn gap(a: Box4, b: Box4) -> f64 {
    (a[0] - b[2]).max(b[0] - a[2]).max(0.)
}
/// 沿页面横轴的交叠占较短区间的比例。
fn x_overlap(a: Box4, b: Box4) -> f64 {
    geo::axis_overlap(a, b, 0, true)
}
/// 沿页面纵轴的交叠占较短区间的比例。
fn y_overlap(a: Box4, b: Box4) -> f64 {
    geo::axis_overlap(a, b, 1, true)
}
/// 取纵向中点作为表格行和页边角色判别的锚点。
fn mid(b: Box4) -> f64 {
    geo::center(b)[1]
}
/// 排除标注、表格和专用文字角色。
fn prose(k: &str) -> bool {
    matches!(k, "text" | "list")
}
/// 可独立裁切的图像类别。
fn crop(k: &str) -> bool {
    matches!(k, "image" | "chart" | "image_block")
}
/// 在保留源块序号的前提下收集正向有位置的块。
fn located<'a>(bs: &'a [Block<'a>]) -> Vec<&'a Block<'a>> {
    bs.iter().filter(|p| p.upright()).collect()
}
/// 提取参与布局置信度计分的冲突；同一页边族沿输出顺序覆盖。
fn scored(bs: &[Block]) -> Factors {
    let list = located(bs);
    let mut found = Factors::new();
    if let Some(r) = assets::equations(&list, false) {
        found.insert("formula_ownership", r);
    }
    if let Some(r) = factors::grid(&list) {
        found.insert("grid_fragmentation", r);
    }
    margins::scored(&list, &mut found);
    if let Some(r) = tables::structure(bs) {
        found.insert("table_structure", r);
    }
    found
}
/// 提供离线复盘使用的完整风险族。仅在用户指定时另列严重的独立公式冲突。
pub fn extract_layout_risk(
    raw: &[RawBlock],
    separate_severe: bool,
) -> indexmap::IndexMap<&'static str, (u32, String)> {
    let bs = project(raw);
    let list = located(&bs);
    let mut found = Factors::new();
    for (k, r) in [
        ("marginal_role", margins::role(&list)),
        (
            "column_reentry",
            factors::column(&list).or_else(|| factors::order(&list)),
        ),
        ("asset_fragmentation", assets::equations(&list, true)),
        ("grid_fragmentation", factors::grid(&list)),
        ("table_structure", tables::structure(&bs)),
        ("paragraph_boundary", paragraph(&bs)),
    ] {
        if let Some(v) = r {
            found.insert(k, v);
        }
    }
    if separate_severe
        && found.contains_key("asset_fragmentation")
        && let Some(r) = assets::equations(&list, false)
    {
        found.insert("formula_ownership", r);
    }
    found
}

mod bands;
mod nested;
mod overlap;
impl Block<'_> {
    /// 直接读取可选原始字段，空值在访问下级记录时仍保持为空。
    fn get(&self, k: &str) -> &Value {
        self.raw.get(k).unwrap_or(&Value::Null)
    }
    /// 清理模型文本首尾的 Unicode 空白，保留正文中的硬换行。
    fn trimmed(&self) -> &str {
        self.text.trim_matches(ucd::is_space)
    }
    /// 物理行数量按原记录统计，空的几何行也计入成员数量。
    fn line_count(&self) -> usize {
        self.get("lines")
            .as_array()
            .map_or(0, Vec::len)
            .max(self.lines.len())
    }
    /// 优先采纳明确绑定关系，其次查询结构树标记的父节点。
    fn child_of(&self, parent: &Block) -> bool {
        if geo::normalize(bounds(self.get("_native_annotation_parent_bbox")), true)
            == Some(parent.b)
        {
            return true;
        }
        let marker = self.get("_pdf_structure");
        let id = &parent.get("_pdf_structure")["node_id"];
        !id.is_null() && (marker["visual_parent"] == *id || marker["inferred_visual_parent"] == *id)
    }
    /// 有结构来源的行使用其实际字形范围；按检测角色决定是否回退到模型行或整块。
    fn geometry(&self, lines: bool, full: bool) -> Cow<'_, [Box4]> {
        if let Some(raw) = self
            .get("_tagged_line_boxes")
            .as_array()
            .filter(|a| !a.is_empty())
        {
            return Cow::Owned(raw.iter().filter_map(bounds).collect());
        }
        if lines && !self.lines.is_empty() {
            return Cow::Borrowed(&self.lines);
        }
        Cow::Borrowed(if full {
            std::slice::from_ref(&self.b)
        } else {
            &[]
        })
    }
}

mod fragment;
mod shards;
mod spatial;
/// 未舍入的模型坐标按协议保留最短十进制和指数，括号区别于三位小数的显示区域。
fn tuple(b: Box4) -> String {
    let parts = b.map(|n| docvortex_schema::json_string(&n, None).expect("finite coordinate"));
    format!("({})", parts.join(", "))
}
impl Block<'_> {
    /// 原始模型框可能保留整数。只有直接引用模型框的诊断才使用原值显示。
    fn original_box(&self) -> String {
        let Some(a) = self.get("bbox").as_array().filter(|a| a.len() == 4) else {
            return tuple(self.b);
        };
        let parts = a
            .iter()
            .map(|n| docvortex_schema::json_string(n, None).expect("JSON coordinate"))
            .collect::<Vec<_>>();
        format!("({})", parts.join(", "))
    }
}
/// 比较由模型框构成的有序元组，所有输入均已剔除非有限值。
fn box_order(a: &Box4, b: &Box4) -> std::cmp::Ordering {
    a.partial_cmp(b).unwrap()
}
impl Block<'_> {
    /// 检查正文中是否存在显式上标或下标样式。
    fn scripted(&self) -> bool {
        self.get("content").as_array().is_some_and(|items| {
            items.iter().any(|v| {
                v["styles"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|s| s == "subscript" || s == "superscript"))
            })
        })
    }
}
mod source;
use docvortex_pdf::{Line, PdfPageVectorGeometry as Vectors};
use source::{Evidence, absolute, ink, line_text};
mod grid;
mod grouping;
mod gutter;
mod image;
mod physical;
#[cfg(feature = "validation")]
mod replay;
/// PDF 点坐标的整数诊断使用就近取偶，保留元组形式。
fn rounded(b: Box4) -> String {
    let [x, y, r, t] = b.map(|x| x.round_ties_even() as i64);
    format!("({x}, {y}, {r}, {t})")
}
mod score;
mod vector;
pub(crate) use score::assessments;
pub use score::{PageLayoutAssessment, assess_layout_page};
