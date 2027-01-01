//! 已知表格区域的文字投影和结构恢复。页面资源只读取一次，可重复查询多个局部框。
use super::*;
use docvortex_core::{median, tables as kernel};
use docvortex_pdf::{Orientation, PdfPage, PdfPageSnapshot, PdfPageVectorGeometry};
use serde_json::Value;
mod spatial;
pub(crate) use spatial::project_pdf_spatial_text;
pub use spatial::{project_native_table_text, project_table_text};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NativeTableRule {
    pub bbox: Box4,
    pub width: f64,
    pub orientation: Orientation,
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NativeTableRectangle {
    pub bbox: Box4,
    pub segment_count: i32,
    pub fill_visible: bool,
    pub stroke_visible: bool,
    #[serde(default)]
    pub form_depth: usize,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PdfTablePage {
    pub page_size: Size,
    pub geometry: PdfPageTextGeometry,
    #[serde(default)]
    pub drawing_lines: Vec<NativeTableRule>,
    #[serde(default)]
    pub rectangles: Vec<NativeTableRectangle>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PdfTableResult {
    pub html: String,
    pub source: String,
    pub confidence: f64,
    #[serde(default)]
    pub diagnostics: Vec<String>,
}
#[derive(Clone, Default)]
pub struct TablePageOptions<'a> {
    pub geometry: Option<&'a PdfPageTextGeometry>,
    pub vector_geometry: Option<&'a PdfPageVectorGeometry>,
    pub snapshot: Option<&'a PdfPageSnapshot>,
}
/// 从显式几何、已验证的整页快照或页面读取建立独立证据，关闭文档后仍可使用。
pub fn prepare_table_page(page: &PdfPage<'_>, opts: TablePageOptions<'_>) -> Result<PdfTablePage> {
    if let Some(s) = opts.snapshot {
        if opts.geometry.is_some() || opts.vector_geometry.is_some() {
            return Err(invalid(
                "snapshot cannot be combined with explicit geometry",
            ));
        }
        s.validate_page(page)?;
    }
    let geometry = match (opts.snapshot, opts.geometry) {
        (Some(s), _) => s.text_geometry(),
        (_, Some(g)) => g.clone(),
        _ => page.get_chars_with_geometry(false)?,
    };
    let vector = opts
        .snapshot
        .map(PdfPageSnapshot::vector_geometry)
        .or(opts.vector_geometry);
    let current;
    let vector = if let Some(v) = vector {
        v
    } else {
        current = page.get_vector_geometry()?;
        &current
    };
    let page_size = opts.snapshot.map_or_else(|| page.size(), |s| s.page_size);
    Ok(PdfTablePage::from_geometry(page_size, geometry, vector))
}
impl PdfTablePage {
    /// 丢弃退化图元，保留有色矩形的填充、描边与嵌套深度。
    pub fn from_geometry(
        page_size: Size,
        geometry: PdfPageTextGeometry,
        vector: &PdfPageVectorGeometry,
    ) -> Self {
        Self::parts(
            page_size,
            geometry,
            &vector.drawing_lines,
            &vector.path_infos,
        )
    }
    /// 原生分析已完成图形过滤，借用当前路径和描边，避免复制矩形分解记录。
    pub(crate) fn parts(
        page_size: Size,
        geometry: PdfPageTextGeometry,
        drawings: &[PdfDrawingLine],
        paths: &[PdfPathInfo],
    ) -> Self {
        let drawing_lines = drawings
            .iter()
            .filter_map(|d| {
                Some(NativeTableRule {
                    bbox: geo::normalize(Some(d.bbox), false)?,
                    width: d.width.max(0.),
                    orientation: d.orientation,
                })
            })
            .collect();
        let rectangles = paths
            .iter()
            .filter_map(|p| {
                Some(NativeTableRectangle {
                    bbox: geo::normalize(Some(p.bbox), false)?,
                    segment_count: p.segment_count,
                    form_depth: p.form_depth,
                    fill_visible: p.fill_visible,
                    stroke_visible: p.stroke_visible,
                })
            })
            .collect();
        Self {
            page_size,
            geometry,
            drawing_lines,
            rectangles,
        }
    }
}
/// 仅四个正交角度可用于旋转表格局部几何。
fn angle(a: i32) -> i32 {
    match a.rem_euclid(360) {
        v @ (0 | 90 | 180 | 270) => v,
        _ => 0,
    }
}
/// 按原始提取索引稳定排列选中的字形，空间投影还需保留零宽换行字符。
fn selected(chars: &[Char], table: Box4, angle: Option<i32>) -> Vec<(&Char, Option<Box4>)> {
    let mut rows =
        kernel::select_boxes(chars.iter().map(|c| Some(c.bbox.0)).collect(), table, angle)
            .into_iter()
            .map(|(i, _, local)| (&chars[i], local))
            .collect::<Vec<_>>();
    rows.sort_by_key(|(c, _)| c.char_idx);
    rows
}
mod ink;
pub(crate) mod text;
use spatial::{alnum, normalize};
use text::{Glyph, Text};
const MAX_PRIMITIVES: usize = 5000;
#[derive(Clone, Copy)]
pub(crate) struct Region<'a> {
    pub page: &'a PdfTablePage,
    pub bbox: Box4,
    pub angle: i32,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub(crate) struct Quality {
    pub stage: &'static str,
    pub text_chars: usize,
    pub abnormal_chars: usize,
}
impl Quality {
    /// 只统计可读正文和异常字符；制表、回车和换行不增加分母。
    fn measure<'a>(parts: impl IntoIterator<Item = &'a str>, stage: &'static str) -> Self {
        let mut q = Self {
            stage,
            text_chars: 0,
            abnormal_chars: 0,
        };
        for s in parts {
            for c in normalize(s).chars() {
                let bad = (c < ' ' && !matches!(c, '\t' | '\r' | '\n'))
                    || matches!(c, '\u{7f}'..='\u{9f}' | '\u{fffd}');
                q.text_chars += usize::from(bad || !ucd::is_space(c));
                q.abnormal_chars += usize::from(bad);
            }
        }
        q
    }
    /// 至少两个异常字符达到百分之五时放弃结构化恢复。
    fn rejected(&self) -> bool {
        self.abnormal_chars >= 2 && self.abnormal_chars * 20 >= self.text_chars
    }
}
#[derive(Serialize)]
pub(crate) struct Prepared {
    pub primitive_count: usize,
    pub text: Option<Text>,
    pub input_quality: Option<Quality>,
    pub rejection: Option<&'static str>,
}
impl<'a> Region<'a> {
    /// 局部转正只在表内执行，原页的选择框保持绝对坐标。
    pub(crate) fn new(page: &'a PdfTablePage, bbox: Box4, rotation: i32) -> Self {
        Self {
            page,
            bbox: geo::ordered(bbox),
            angle: angle(rotation),
        }
    }
    /// 表格恢复每个阶段共享同一份去重后的原字和图元证据。
    pub(crate) fn prepare(self) -> Prepared {
        let page = self.page;
        let b = self.bbox;
        let valid = geo::normalize(Some(b), true).is_some();
        let primitive_count = if valid {
            page.drawing_lines
                .iter()
                .map(|v| v.bbox)
                .chain(page.rectangles.iter().map(|r| r.bbox))
                .filter_map(|v| geo::normalize(Some(v), false))
                .filter(|&v| lines::merge::intersects(v, b))
                .count()
        } else {
            0
        };
        let mut result = Prepared {
            primitive_count,
            text: None,
            input_quality: None,
            rejection: None,
        };
        let [w, h] = page.page_size;
        if !valid || w <= 0. || h <= 0. || b[0] < 0. || b[1] < 0. || b[2] > w || b[3] > h {
            result.rejection = Some("input_geometry")
        } else if primitive_count > MAX_PRIMITIVES {
            result.rejection = Some("primitive_limit")
        } else {
            let members = selected(&page.geometry.chars, b, Some(self.angle));
            let q = Quality::measure(
                members
                    .iter()
                    .filter(|(c, local)| local.is_some() && c.is_generated != Some(true))
                    .map(|(c, _)| c.text.as_str()),
                "input",
            );
            if q.rejected() {
                result.rejection = Some("text_quality");
                result.input_quality = Some(q)
            } else {
                result.text = text::build(self, members);
                if result.text.is_none() {
                    result.rejection = Some("native_text")
                } else {
                    result.input_quality = Some(q)
                }
            }
        }
        result
    }
}
/// 紧密的原生格线候选和单元文字共用同一边界合并顺序。
fn union(boxes: impl Iterator<Item = Box4>) -> Box4 {
    boxes.reduce(geo::union_pair).unwrap_or_default()
}
/// 局部横向跨度。
fn width(b: Box4) -> f64 {
    b[2] - b[0]
}
/// 局部纵向跨度。
fn height(b: Box4) -> f64 {
    b[3] - b[1]
}
/// 原始表格只对基本与扩展 A 汉字省略自动间隔。
fn han(c: char) -> bool {
    matches!(c, '\u{3400}'..='\u{9fff}')
}
pub(crate) mod cell;
pub(crate) mod grid;
use grid::{Candidate, Cell, Grid, Spec};
/// 差分构建独立运行网格分配，不受候选生成器的选择影响。
#[cfg(feature = "validation")]
pub(crate) fn check_grid(mut q: Value) -> Value {
    let text: Text = serde_json::from_value(q["text"].take()).unwrap();
    let grid: Grid = serde_json::from_value(q).unwrap();
    serde_json::json!(grid.build(&text))
}
pub(crate) mod vector;
const MAX_TRACKS: usize = 200;
const MAX_CELLS: usize = 10000;
impl Region<'_> {
    /// 局部坐标的宽高随四分之一周旋转交换。
    fn size(self) -> Size {
        let b = self.bbox;
        if matches!(self.angle, 90 | 270) {
            [height(b), width(b)]
        } else {
            [width(b), height(b)]
        }
    }
    /// 优先保留精确裁剪，仅在原框无交集时借用相邻细边线。
    fn local(self, b: Box4, halo: f64) -> Option<Box4> {
        let t = self.bbox;
        if let Some(v) = kernel::local_box(b, t, self.angle) {
            return Some(v);
        }
        if halo <= 0. {
            return None;
        }
        let c = geo::intersection(b, [t[0] - halo, t[1] - halo, t[2] + halo, t[3] + halo]);
        geo::nonempty(c).then(|| {
            geo::rotate(
                [c[0] - t[0], c[1] - t[1], c[2] - t[0], c[3] - t[1]],
                [width(t), height(t)],
                self.angle,
            )
        })
    }
}
/// 沿一维排序后以组内补偿均值吸附，重复坐标按出现次数计权。
fn cluster(values: impl IntoIterator<Item = f64>, tolerance: f64) -> Vec<f64> {
    let mut v = values.into_iter().collect::<Vec<_>>();
    v.sort_by(f64::total_cmp);
    let (mut total, mut error, mut n) = (0_f64, 0_f64, 0_usize);
    let mut means = Vec::new();
    for x in v {
        if n != 0 && (x - (total + error) / n as f64).abs() > tolerance {
            means.push((total + error) / n as f64);
            (total, error, n) = (0., 0., 0);
        }
        let next = total + x;
        error += if total.abs() >= x.abs() {
            (total - next) + x
        } else {
            (x - next) + total
        };
        total = next;
        n += 1;
    }
    if n != 0 {
        means.push((total + error) / n as f64)
    }
    means
}
/// 差分回放页内原始证据，覆盖线段与矩形的每个分支。
#[cfg(feature = "validation")]
pub(crate) fn check_vector(r: Region, diagnose: bool) -> Value {
    let mut attempts = diagnose.then(Vec::new);
    let t = r.prepare().text;
    let candidates = t
        .map(|t| vector::build(r, &t, attempts.as_mut()))
        .unwrap_or_default();
    serde_json::json!({"candidates":candidates,"attempts":attempts})
}

/// 分隔置信度在半到一之间，定点求和后按最近偶数舍入，避免均值出现二次舍入。
fn support_mean(values: &[f64]) -> f64 {
    let n = values.len() as u128;
    if n == 0 {
        return 1.;
    }
    const SCALE: f64 = (1_u64 << 53) as f64;
    let sum = values.iter().map(|v| (v * SCALE) as u128).sum::<u128>();
    let (q, r) = (sum / n, sum % n);
    (q + u128::from(2 * r > n || 2 * r == n && q % 2 == 1)) as f64 / SCALE
}
mod sparse;
mod text_grid;
use sparse::{Rule, clusters, middle, separator, spec, unique};
mod hybrid;
use serde_json::json;
use text::{Row, Token};
type Choice<T> = std::result::Result<T, &'static str>;
/// 比较一行中相邻词元时先用横坐标排序，基线用于稳定处理相同起点。
fn token_order(a: &Token, b: &Token) -> std::cmp::Ordering {
    a.bbox[0]
        .total_cmp(&b.bbox[0])
        .then_with(|| a.bbox[1].total_cmp(&b.bbox[1]))
}
/// 查找中心落点所归属的一维区间，公共边界由较早区间取得。
fn locate(axis: &[f64], value: f64) -> Option<usize> {
    axis.windows(2).position(|p| p[0] <= value && value <= p[1])
}
/// 验证坐标严格递增。
fn increasing(v: &[f64]) -> bool {
    v.windows(2).all(|p| p[1] > p[0])
}
impl<'a> Region<'a> {
    /// 收集原始框内绘图的裁剪结果，方向以旋转后的形状为准。
    fn drawing_boxes(self) -> impl Iterator<Item = Box4> + 'a {
        self.page.drawing_lines.iter().filter_map(move |l| {
            geo::normalize(Some(l.bbox), false).and_then(|b| self.local(b, 0.))
        })
    }
}
/// 候选落格时把首个硬性拒绝条件、拆词及歧义比例写入审计记录。
fn checked(grid: &Grid, t: &Text, d: &mut Value) -> Choice<Candidate> {
    let mut diag = grid::Diagnostic::default();
    let out = grid.evaluate(t, &mut diag);
    if let Some(n) = diag.split {
        d["token_split_count"] = json!(n);
        d["ambiguous_glyph_ratio"] = json!(diag.ambiguity)
    }
    d["candidate_rejection_gate"] = json!(diag.gate);
    out.ok_or(diag.gate.unwrap_or("candidate_hard_gate"))
}
/// 独立验证全部候选，不让前一来源的成功令低优先级路径失去覆盖。
#[cfg(feature = "validation")]
pub(crate) fn variant(op: &str, r: Region) -> Value {
    let mut d = Vec::new();
    let t = r.prepare().text.unwrap();
    let c = match op {
        "text_grid" => text_grid::build(r, &t, Some(&mut d)),
        "hybrid" => hybrid::build(r, &t, Some(&mut d)),
        "row_group" => return json!(row_groups::build(r, &t)),
        "column_group" => return json!(column_groups::build(r, &t, None)),
        "body" => return json!(body::build(r, &t)),
        "rowspan" => return json!(repeat::paired(r, &t, &aligned::regroup(&t))),
        "aligned" => {
            let a = aligned::regroup(&t);
            return json!({"text":a,"candidate":aligned::build(r,&a)});
        }
        "centered" => return json!(numeric::centered(r, &t)),
        "banded_numeric" => {
            let mut d = json!({});
            let c = numeric::banded(r, &t, &mut d);
            return json!({"candidates":c,"attempts":d});
        }
        "multi" => multi::build(r, &t, Some(&mut d)),
        "rule_band" => multi::rule_band(r, &t, Some(&mut d)).into_iter().collect(),
        "interleaved" => {
            let mut d = json!({});
            let c = ruled::build(r, &t, &mut d);
            return json!({"candidates":c,"attempts":d});
        }
        "nested" => {
            let e = nested::find(r, &t);
            return json!({"nested":e,"candidate":nested::build(r,&t,&e)});
        }
        _ => panic!("unknown table variant {op}"),
    };
    json!({"candidates":c,"attempts":d})
}
mod nested;
/// 频次相同取首次出现的值，保持行遍历顺序。
fn mode<K: Copy + Eq + std::hash::Hash>(values: impl IntoIterator<Item = K>) -> Option<(K, usize)> {
    let mut counts = HashMap::new();
    for (i, k) in values.into_iter().enumerate() {
        counts.entry(k).or_insert((0, std::cmp::Reverse(i))).0 += 1
    }
    counts
        .into_iter()
        .max_by_key(|(_, v)| *v)
        .map(|(k, (n, _))| (k, n))
}
mod ruled;
use sparse::{atomic, complete, integrity, maximum, minimum};
mod aligned;
mod multi;
mod numeric;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NumericRegion {
    pub bbox: Box4,
    pub line_indices: std::collections::BTreeSet<i64>,
}
/// 仅当独立数值行数充分时搜索金额表；已被其他表格占据的区域不得再次认领。
pub fn detect_aligned_numeric_tables(
    page: &PdfTablePage,
    lines: &[Item],
    excluded: &[Box4],
) -> Vec<NumericRegion> {
    if !possibly_numeric(lines) {
        return vec![];
    }
    aligned::regions(page, excluded)
        .into_iter()
        .map(|bbox| NumericRegion {
            bbox,
            line_indices: lines
                .iter()
                .filter(|v| geo::overlap(v.bbox, bbox, false) >= 0.8)
                .map(|v| v.source_index)
                .collect(),
        })
        .collect()
}

mod repeat;
mod seams;
/// 使用既有完整候选独立检测横带细分和列缝修复，保留所有父格位置。
#[cfg(feature = "validation")]
pub(crate) fn refinement(op: &str, mut q: Value, r: Region) -> Value {
    let t: Text = serde_json::from_value(q["text"].take()).unwrap();
    let c: Candidate =
        serde_json::from_value(q[if op == "repeated" { "coarse" } else { "grid" }].take()).unwrap();
    json!(match op {
        "repeated" => repeat::repeated(r, &t, &c),
        "seams" => seams::refine(r, &t, &c),
        "single" => body::single(r, &t, &c),
        _ => panic!("unknown refinement {op}"),
    })
}
mod body;
mod column_groups;
mod engine;
mod row_groups;
/// 对指定表框重新取证，包含所有未进入最终结果的候选及拒绝原因。恢复失败时单独返回 error 字段。
pub fn diagnose_table_region(page: &PdfTablePage, bbox: Box4, angle: i32) -> Value {
    let r = Region::new(page, bbox, angle);
    match engine::evaluate(r) {
        Ok(e) => engine::diagnose(r, e),
        Err(error) => json!({"error": error}),
    }
}
/// 验证模式只复现上游明确登记的故障，不更改进程或其他线程的选优函数。
#[cfg(feature = "validation")]
pub(crate) fn evaluate_direct(op: &str, r: Region, fault: bool) -> Result<Value> {
    let e = if fault {
        engine::corrupted(r)
    } else {
        engine::evaluate(r)
    }?;
    Ok(match op {
        "evaluate" => json!(e),
        "recover" => json!(engine::materialize(e)),
        "diagnose" => engine::diagnose(r, e),
        _ => panic!("unknown evaluation {op}"),
    })
}
pub(crate) mod styles;
/// 无可靠候选对应正常的空结果；恢复过程中发生的错误保留原有诊断。
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct PdfTableRecoveryError(#[from] pub docvortex_schema::DocumentError);
/// 对同一页面的指定表格框独立恢复，包含上下标、必要的排版对比和结构诊断。
pub fn recover_table_region(
    page: &PdfTablePage,
    bbox: Box4,
    angle: i32,
) -> std::result::Result<Option<PdfTableResult>, PdfTableRecoveryError> {
    let Some((html, r)) = materialize(Region::new(page, bbox, angle), false, false, None)? else {
        return Ok(None);
    };
    Ok(Some(PdfTableResult {
        html,
        source: r.source,
        confidence: r.confidence,
        diagnostics: r.diagnostics,
    }))
}
/// 强封闭网格的落字也须完整且唯一。保留未装饰的底层候选供版面决策复用。
pub(crate) fn materialize(
    r: Region,
    fonts: bool,
    printed: bool,
    tracks: Option<(&[f64], &[f64])>,
) -> Result<Option<(String, engine::Native)>> {
    let Some(mut result) = engine::materialize(engine::evaluate(r)?) else {
        return Ok(None);
    };
    if let Some((x, y)) = tracks {
        let [l, t, _, _] = r.bbox;
        let specs = y
            .windows(2)
            .enumerate()
            .flat_map(|(i, v)| {
                x.windows(2).enumerate().map(move |(j, u)| {
                    Spec::new(i, j, 1, 1, [u[0] - l, v[0] - t, u[1] - l, v[1] - t])
                })
            })
            .collect();
        let Some(c) = grid::full(specs, &result.text, "independent_closed_grid", false) else {
            return Ok(None);
        };
        result.html = grid::html(c.rows, &c.cells, |v| {
            docvortex_common::assets::escape_html(&v.content, false)
        });
        result.rows = c.rows;
        result.cols = c.cols;
        result.cells = c.cells;
        result.confidence = c.score;
        result.source = "vector_grid".into();
        result.diagnostics = c.issues;
    }
    Ok(Some((styles::render(r, &result, fonts, printed)?, result)))
}

/// 数字行数不足时跳过整页字形与轨道的准备工作。
pub(crate) fn possibly_numeric(lines: &[Item]) -> bool {
    static AMOUNT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:[+−-]?\(?\d+(?:[.,]\d+)*\)?|[-–—])$").unwrap());
    lines
        .iter()
        .filter(|v| AMOUNT.is_match(v.text.trim_matches(ucd::is_space)))
        .take(9)
        .count()
        >= 9
}
/// 按原始字符和局部边界建立区域文字，不施加整页候选的结构门槛。
pub(crate) fn region_text(r: Region) -> Option<Text> {
    text::build(r, selected(&r.page.geometry.chars, r.bbox, Some(r.angle)))
}
/// 仅返回恢复的物理单元，供整页提名验证行列和字符守恒。
pub(crate) fn native(r: Region) -> Option<engine::Native> {
    // 整页提名的临时网格无法验证时放弃该候选，独立恢复入口则向调用方返回错误。
    engine::materialize(engine::evaluate(r).ok()?)
}
pub(crate) use numeric::value as numeric_value;
pub(crate) mod output;
pub(crate) use spatial::labels;

#[cfg(test)]
mod regression;
