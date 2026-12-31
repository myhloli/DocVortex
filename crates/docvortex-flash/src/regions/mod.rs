//! 全页表格候选和对应的原件行列证据，坐标均以页面左上为原点。
use super::*;
use std::collections::BTreeSet;
use table::NativeTableRule as Axis;
mod filled;
pub(crate) use filled::{nested, tiled};
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Annotation {
    pub kind: String,
    pub bbox: Box4,
    pub line_indices: BTreeSet<i64>,
    pub line_bboxes: BTreeMap<i64, Box4>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct Verification {
    pub verified_region_rows: usize,
    pub verified_region_columns: usize,
    pub verified_region_gutters: Vec<Size>,
    pub verified_region_body_band: Option<Size>,
    pub verified_period_columns: usize,
    pub verified_period_dependencies: Vec<Box4>,
    pub verified_grid_tracks: Option<(Vec<f64>, Vec<f64>)>,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct Candidate {
    pub bbox: Box4,
    pub local_bbox: Box4,
    pub angle: i32,
    pub score: f64,
    pub core_bbox: Option<Box4>,
    pub line_indices: BTreeSet<i64>,
    pub annotations: Vec<Annotation>,
    pub inferred_grid: Vec<Axis>,
    pub preserve_inline_font_styles: bool,
    pub inferred_grid_authoritative: bool,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub verification: Option<Verification>,
    /// 已确认的规则表题按候选身份携带，保留排序或过滤后的实际归属。
    #[serde(skip)]
    pub confirmed: Vec<(Box4, bool)>,
}
impl Candidate {
    /// 核心区、文字区及局部转正坐标完全一致的水平候选。
    fn horizontal(b: Box4, score: f64) -> Self {
        Self {
            bbox: b,
            local_bbox: b,
            core_bbox: Some(b),
            score,
            ..Default::default()
        }
    }
    /// 转换回页面轴线时不需要保留原始 PDF 描边端点。
    fn order(&self, other: &Self) -> std::cmp::Ordering {
        self.bbox[1]
            .total_cmp(&other.bbox[1])
            .then_with(|| self.bbox[0].total_cmp(&other.bbox[0]))
    }
}
impl From<&PdfDrawingLine> for Axis {
    /// 保留描边宽度和局部方向，后续投影使用包围框。
    fn from(d: &PdfDrawingLine) -> Self {
        Self {
            bbox: d.bbox,
            width: d.width,
            orientation: d.orientation,
        }
    }
}
/// 水平方向宽度。
fn width(b: Box4) -> f64 {
    b[2] - b[0]
}
/// 竖直方向高度。
fn height(b: Box4) -> f64 {
    b[3] - b[1]
}
/// 仅计入基本区中的单个汉字。
pub(crate) fn cjk(c: &Char) -> bool {
    c.text.len() == 3 && matches!(c.text.chars().next(), Some('\u{4e00}'..='\u{9fff}'))
}
impl Source {
    /// 原生汉字松框显著偏高且墨迹正常时才切换专用候选。
    pub(crate) fn inflated(&self) -> bool {
        inflated_chars(&self.chars)
    }
}
/// 支持重切或拆分后的字符子集，按当前行集合独立判断中文松框异常。
pub(crate) fn inflated_chars<'a>(chars: impl IntoIterator<Item = &'a Char>) -> bool {
    let mut w = vec![];
    let mut loose = vec![];
    let mut ink = vec![];
    for c in chars {
        if cjk(c)
            && let Some(b) = c.tight_bbox.flatten()
        {
            w.push(width(c.bbox.0));
            loose.push(height(c.bbox.0));
            ink.push(height(b));
        }
    }
    if w.len() < 20 {
        return false;
    }
    let x = median(w);
    x > 0. && median(loose) >= 2.2 * x && (0.5 * x..=1.4 * x).contains(&median(ink))
}
pub(crate) mod rules;
pub(crate) use rules::multicolumn;
/// 外框与内部轨道贯穿候选，且文字占据独立行列，才能抵抗附近图题的认领。
pub(crate) fn closed(s: &Source, c: &Candidate, small: bool) -> bool {
    let b = c.core_bbox.unwrap_or(c.bbox);
    if c.angle != 0
        || !geo::nonempty(b)
        || s.snap
            .objects
            .form_bboxes
            .iter()
            .any(|&v| geo::overlap(b, v, false) >= 0.95 && geo::area(v) > 1.5 * geo::area(b))
    {
        return false;
    }
    let lines = s
        .lines
        .iter()
        .filter(|l| c.line_indices.contains(&l.source_index))
        .collect::<Vec<_>>();
    let min = if small { 2 } else { 3 };
    if lines.len() < 2 * min {
        return false;
    }
    let em = median(
        lines
            .iter()
            .map(|l| l.effective_height)
            .filter(|&h| h > 0.)
            .collect(),
    );
    let t = (0.2 * em).max(1.);
    for i in 0..2 {
        let a = 1 - i;
        let o = if i == 0 {
            Orientation::Vertical
        } else {
            Orientation::Horizontal
        };
        let mut coords = s
            .drawings
            .iter()
            .filter(|r| {
                r.orientation == o
                    && (r.bbox[a] - b[a]).abs() <= t
                    && (r.bbox[a + 2] - b[a + 2]).abs() <= t
                    && (b[i] - t..=b[i + 2] + t).contains(&r.bbox[i])
            })
            .map(|r| round(geo::center(r.bbox)[i], 2))
            .collect::<Vec<_>>();
        coords.sort_by(f64::total_cmp);
        coords.dedup();
        let needed = if i == 0 { 2 } else { min };
        if coords.len() <= needed
            || (coords[0] - b[i]).abs() > t
            || (coords.last().unwrap() - b[i + 2]).abs() > t
        {
            return false;
        }
        if lines
            .iter()
            .map(|l| coords.partition_point(|&v| v < geo::center(l.bbox)[i]))
            .collect::<HashSet<_>>()
            .len()
            < needed
        {
            return false;
        }
    }
    true
}
/// 图形本身可能包含横线，只有完整检测确认的封闭表格才作为独立屏障。
pub(crate) fn closed_regions(s: &Source) -> Vec<Box4> {
    detect(s, &[])
        .iter()
        .filter(|c| closed(s, c, true))
        .map(Candidate::core)
        .collect()
}
/// 从完整网格中取出未旋转横边，防止把页顶表格误识为页眉横线。
pub(crate) fn connected_headers(s: &Source) -> Vec<Box4> {
    let fs = rules::fragments(s.lines.iter().filter(|l| l.angle == 0), s.size);
    if fs.is_empty() {
        return vec![];
    }
    let axes = rules::axes(&s.drawings, s.size, 0);
    rules::grids(&axes, rules::em(&fs))
        .into_iter()
        .flatten()
        .filter(|r| r.orientation == Orientation::Horizontal)
        .map(|r| r.original_bbox)
        .collect()
}
mod merge;
pub(super) use merge::detect;
pub(crate) mod notes;
use rules::{Fragment, Row, Rule};
/// 横坐标使用当前文本方向的局部中心。
fn cx(b: Box4) -> f64 {
    geo::center(b)[0]
}
/// 纵坐标使用当前文本方向的局部中心。
fn cy(b: Box4) -> f64 {
    geo::center(b)[1]
}
impl Candidate {
    /// 无独立表体框的旧式候选以包围框表示核心。
    pub(crate) fn core(&self) -> Box4 {
        self.core_bbox.unwrap_or(self.bbox)
    }
}
/// 每个书写方向单独准备文字片段、轴线、表题和稳定的行视图。
struct View<'a> {
    angle: i32,
    size: Size,
    em: f64,
    axes: Vec<Rule>,
    fs: Vec<Fragment<'a>>,
    rows: Vec<Row<'a>>,
    captions: Vec<Fragment<'a>>,
}
impl<'a> View<'a> {
    /// 根据同一方向的行高计算全部容差，不混用横排和竖排的文字高度。
    fn new(s: &'a Source, angle: i32) -> Self {
        let fs = rules::fragments(s.lines.iter().filter(|l| l.angle == angle), s.size);
        let em = rules::em(&fs);
        let rows = rules::rows(&fs, em);
        let axes = rules::axes(&s.drawings, s.size, angle);
        let captions = notes::captions(&fs, em);
        Self {
            size: s.size,
            angle,
            axes,
            fs,
            rows,
            captions,
            em,
        }
    }
    /// 局部尺寸以转正后为准。
    fn size(&self) -> Size {
        if matches!(self.angle, 90 | 270) {
            [self.size[1], self.size[0]]
        } else {
            self.size
        }
    }
    /// 从已有候选中按间距选择最近的页上表题。
    fn caption(&self, b: Box4) -> Option<&'a Item> {
        self.captions
            .iter()
            .filter(|f| {
                geo::axis_overlap(f.b, b, 0, true) >= 0.05
                    && (-self.em..=12. * self.em).contains(&(b[1] - f.b[3]))
            })
            .min_by(|l, r| (b[1] - l.b[3]).abs().total_cmp(&(b[1] - r.b[3]).abs()))
            .map(|f| f.line)
    }
}
pub(crate) mod bands;
mod closed;
#[cfg(feature = "validation")]
/// 同时返回各独立提名阶段和最终结果；没有任何预期候选作为输入。
pub(crate) fn check(s: &Source, q: &serde_json::Value) -> serde_json::Value {
    use serde_json::json;
    let mut audit = merge::Audit {
        log: Some(json!({"captions":[],"drafts":[],"closed":[],"kept":[]})),
    };
    let excluded: Vec<Box4> = serde_json::from_value(q["excluded"].clone()).unwrap();
    // 原测试直接调用单个检测器时复用同一入口，保留所有候选、原文成员、列轨及标注。
    if let Some(name) = q["detector"].as_str() {
        let out = match name {
            "open" => open::detect(s, &excluded),
            "year" => numeric::years(s, &excluded),
            "numeric" => numeric::aligned(s, &excluded),
            "metric" => numeric::metrics(s, &excluded),
            "unruled" => numeric::unruled(s, &excluded),
            "mixed" => mixed::detect(s, &excluded),
            "blank" | "pair" => captioned::bounded_pairs(s, &excluded, name == "blank"),
            "clipped" => captioned::clipped(s, &excluded).into_iter().collect(),
            other => panic!("未知表格检测器 {other}"),
        };
        return json!({(name):out});
    }
    let mut owners: Option<merge::Owners> = serde_json::from_value(q["owners"].clone()).unwrap();
    let graphics: Vec<Box4> = serde_json::from_value(q["graphics"].clone()).unwrap();
    let result = merge::find(s, &excluded, &graphics, owners.as_mut(), &mut audit);
    audit.put("result", &result);
    audit.put("owners", &owners);
    audit.log.unwrap()
}
pub(crate) mod captioned;
mod prose;
impl Axis {
    /// 合成纵向轨道保留零点一的实际笔宽。
    fn vertical(x: f64, top: f64, bottom: f64) -> Self {
        Self {
            bbox: [x - 0.05, top, x + 0.05, bottom],
            width: 0.1,
            orientation: Orientation::Vertical,
        }
    }
    /// 合成横向轨道按中心位置向两边展开半个笔宽。
    fn horizontal(y: f64, left: f64, right: f64) -> Self {
        Self {
            bbox: [left, y - 0.05, right, y + 0.05],
            width: 0.1,
            orientation: Orientation::Horizontal,
        }
    }
}
impl Annotation {
    /// 以来源行号为键归并物理行框，去除空注释。
    pub(crate) fn from_lines<'a>(
        kind: &str,
        lines: impl IntoIterator<Item = &'a Item>,
    ) -> Option<Self> {
        let line_bboxes = lines
            .into_iter()
            .map(|l| (l.source_index, l.bbox))
            .collect::<BTreeMap<_, _>>();
        let bbox = union(line_bboxes.values().copied())?;
        Some(Self {
            bbox,
            line_indices: line_bboxes.keys().copied().collect(),
            line_bboxes,
            kind: kind.into(),
        })
    }
}
/// 只按顶部和左侧排序，并列对象保持原顺序。
fn position(a: Box4, b: Box4) -> std::cmp::Ordering {
    (a[1], a[0]).partial_cmp(&(b[1], b[0])).unwrap()
}
/// 已有容器占据较小区域指定比例时不重复提名。
fn blocked(b: Box4, excluded: &[Box4], threshold: f64) -> bool {
    excluded
        .iter()
        .any(|&v| geo::overlap(b, v, true) >= threshold)
}
/// 以当前行中心中位数吸收邻近文字，平局时优先左侧成员。
fn center_rows(mut members: Vec<&Item>, t: f64) -> Vec<Vec<&Item>> {
    members.sort_by(|a, b| {
        (cy(a.bbox), a.bbox[0])
            .partial_cmp(&(cy(b.bbox), b.bbox[0]))
            .unwrap()
    });
    let mut rows: Vec<Vec<&Item>> = vec![];
    for l in members {
        if let Some(row) = rows.last_mut()
            && (cy(l.bbox) - median(row.iter().map(|p| cy(p.bbox)).collect())).abs() <= t
        {
            row.push(l)
        } else {
            rows.push(vec![l])
        }
    }
    rows
}
impl Candidate {
    /// 仅用文字行生成核心成员，附属题名与注释可以扩大视觉框但不改变表体框。
    fn with_annotations<'a>(
        b: Box4,
        score: f64,
        lines: impl IntoIterator<Item = &'a Item>,
        annotations: Vec<Annotation>,
        grid: Vec<Axis>,
    ) -> Self {
        Self {
            bbox: annotations
                .iter()
                .fold(b, |u, a| geo::union_pair(u, a.bbox)),
            line_indices: lines.into_iter().map(|l| l.source_index).collect(),
            annotations,
            inferred_grid: grid,
            ..Self::horizontal(b, score)
        }
    }
}
mod numeric;
/// 竖轨按列序、横轨按行序输出，保持表格物化时的轨道顺序。
fn grid(b: Box4, xs: &[f64], ys: &[f64]) -> Vec<Axis> {
    xs.iter()
        .map(|&x| Axis::vertical(x, b[1], b[3]))
        .chain(ys.iter().map(|&y| Axis::horizontal(y, b[0], b[2])))
        .collect()
}
/// 收集不参与公式、图题和页边标记的有效水平行。
fn plain(s: &Source) -> Vec<&Item> {
    s.lines
        .iter()
        .filter(|l| {
            l.angle == 0
                && l.semantic_type.is_none()
                && l.effective_height > 0.
                && !l.formula_candidate_only
                && !l.caption_start
        })
        .collect()
}
/// 非空文本集合的排印高度中位数。
fn line_em(lines: &[&Item]) -> f64 {
    median(lines.iter().map(|l| l.effective_height).collect())
}
/// 将选中的文本行按实际横排方向重新建立视觉行，保留来源编号。
fn horizontal_rows<'a>(
    lines: impl IntoIterator<Item = &'a Item>,
    size: Size,
    em: f64,
) -> Vec<Row<'a>> {
    rules::rows(&rules::fragments(lines.into_iter(), size), em)
}
/// 普通跨格表头只使用高覆盖率的粗体签名作准入证据。
fn bold(l: &Item) -> bool {
    l.font_coverage >= 0.75
        && l.font_signature.as_ref().is_some_and(|(name, flags)| {
            inline::detection::bold_metadata(name, *flags, l.dominant_font_weight)
        })
}
/// 数列最大值与最小值之差，用于判定列起止位置漂移。
pub(crate) fn spread(values: impl Iterator<Item = f64>) -> f64 {
    let (lo, hi) = values.fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| {
        (l.min(v), h.max(v))
    });
    hi - lo
}
mod shaded;
/// 从整数字符读取页内计数，支持 Unicode 十进制数字。
fn decimal(text: &str) -> Option<usize> {
    text.chars().try_fold(0usize, |v, c| {
        v.checked_mul(10)?
            .checked_add(ucd::decimal_value(c)? as usize)
    })
}
/// 相邻行以墨迹间隙的中线作为分隔，首末行保留完整边界。
fn row_edges(b: Box4, boxes: &[Box4]) -> Vec<f64> {
    std::iter::once(b[1])
        .chain(boxes.windows(2).map(|p| (p[0][3] + p[1][1]) / 2.))
        .chain([b[3]])
        .collect()
}
mod binding;
pub(crate) mod independent;
mod join;
pub(crate) mod mixed;
mod open;
mod periods;
mod stripes;
pub(crate) mod visual;
/// 规则标注绑定完成后按原候选索引写回，后续过滤不改变已确认的归属。
pub(crate) fn propose(s: &Source, excluded: &[Box4], graphics: &[Box4]) -> Vec<Candidate> {
    let mut owners = merge::Owners::new();
    let mut cs = merge::find(
        s,
        excluded,
        graphics,
        Some(&mut owners),
        &mut merge::Audit::default(),
    );
    for (i, labels) in owners {
        cs[i as usize].confirmed = labels
    }
    cs
}
/// 对齐数值表能够抵抗强图形抢占，复用与表格候选相同的数字证据。
pub(crate) fn numeric_boxes(s: &Source) -> Vec<Box4> {
    numeric::aligned(s, &s.images)
        .into_iter()
        .map(|c| c.bbox)
        .collect()
}

/// 末表之后只允许页眉、页脚或页码。完整的上下边与三条以上贯穿列轨共同提供下一页的续表提示。
pub(crate) fn trailing<'a>(
    s: &Source,
    drawings: &[PdfDrawingLine],
    fixed: &[&serde_json::Value],
    remaining: impl Iterator<Item = &'a Item>,
) -> Option<source::Continuation> {
    let marginal = |v: Option<&str>| matches!(v, Some("header" | "footer" | "page_number"));
    let (index, &table) = fixed
        .iter()
        .enumerate()
        .rev()
        .filter(|(_, v)| v["type"] == "table" && v["angle"].as_i64().unwrap_or(0) == 0)
        .max_by(|a, b| graphics::bbox(a.1)[3].total_cmp(&graphics::bbox(b.1)[3]))?;
    let b = graphics::bbox(table);
    let h = s
        .lines
        .iter()
        .map(|l| l.effective_height)
        .filter(|&h| h > 0.)
        .collect::<Vec<_>>();
    let em = if h.is_empty() { 1. } else { median(h) };
    let t = (0.25 * em).max(2.);
    if fixed.iter().enumerate().any(|(i, v)| {
        i != index && !marginal(v["type"].as_str()) && graphics::bbox(v)[3] > b[3] + t
    }) || remaining
        .filter(|l| !marginal(l.semantic_type.as_deref()))
        .any(|l| l.bbox[3] > b[3] + t)
    {
        return None;
    }
    let axes = rules::axes(drawings, s.size, 0);
    let mut horizontal = axes
        .iter()
        .copied()
        .filter(|r| {
            r.orientation == Orientation::Horizontal
                && (r.bbox[0] - b[0]).abs() <= t
                && (r.bbox[2] - b[2]).abs() <= t
                && (b[1] - t..=b[3] + t).contains(&r.y())
        })
        .collect::<Vec<_>>();
    horizontal.sort_by(|l, r| l.y().total_cmp(&r.y()));
    if horizontal.len() < 2
        || (horizontal[0].y() - b[1])
            .abs()
            .max((horizontal.last()?.y() - b[3]).abs())
            > t
    {
        return None;
    }
    let tracks = rules::tracks(&horizontal, &axes, em);
    if tracks.len() < 3 || (tracks[0] - b[0]).abs().max((tracks.last()? - b[2]).abs()) > t {
        return None;
    }
    Some(source::Continuation {
        page_index: s.page_index,
        angle: 0,
        positions: tracks.into_iter().map(|x| x / s.size[0]).collect(),
        tolerance: t / s.size[0],
    })
}
/// 有效表题约束填色图形竞争，使用与表区推断相同的标签识别。
pub(crate) fn captions(s: &Source, em: f64) -> Vec<Box4> {
    let fs = rules::fragments(s.lines.iter().filter(|l| l.angle == 0), s.size);
    notes::captions(&fs, em)
        .iter()
        .filter(|f| annotations::strong(&f.line.text))
        .map(|f| f.b)
        .collect()
}

/// 丢弃水印 Form 后，只裁取确有多行多列轮廓字、未被现有图文覆盖的闭合网格。
pub(crate) fn outlined(s: &Source, covered: &[Box4]) -> Vec<serde_json::Value> {
    let mut output = vec![];
    if s.raster.discarded.is_empty() || s.snap.paths.len() < 20 {
        return output;
    }
    let heights = s
        .lines
        .iter()
        .map(|l| l.effective_height)
        .filter(|&h| h > 0.)
        .collect::<Vec<_>>();
    if heights.is_empty() {
        return output;
    }
    let em = median(heights);
    let t = (0.3 * em).max(1.5);
    let axes = rules::axes(&s.drawings, s.size, 0);
    for group in rules::grids(&axes, em) {
        if group.len() < 4 {
            continue;
        }
        let b = union(group.iter().map(|r| r.bbox)).unwrap();
        if covered.iter().any(|&r| geo::overlap(b, r, false) >= 0.9)
            || s.lines
                .iter()
                .any(|l| !l.blank() && geo::overlap(l.bbox, b, false) >= 0.8)
        {
            continue;
        }
        let rails = axes
            .iter()
            .filter(|r| {
                r.orientation == Orientation::Vertical
                    && r.bbox[1] <= b[1] + t
                    && r.bbox[3] >= b[3] - t
                    && (b[0] - t..=b[2] + t).contains(&r.x())
            })
            .collect::<Vec<_>>();
        let mut xs = rails.iter().map(|r| r.x()).collect::<Vec<_>>();
        xs.sort_by(f64::total_cmp);
        if xs.len() < 4
            || (xs[0] - b[0]).abs() > t
            || (xs.last().unwrap() - b[2]).abs() > t
            || xs.windows(2).any(|p| p[1] - p[0] < 2. * em)
        {
            continue;
        }
        let mut cells = HashMap::new();
        let mut xcols = HashSet::new();
        let mut yrows = HashSet::new();
        for p in &s.snap.paths {
            let q = p.bbox;
            if !p.fill_visible
                || p.segment_count < 4
                || !(0.1..=2.5 * em).contains(&width(q))
                || !(0.1..=2.5 * em).contains(&height(q))
                || geo::overlap(q, b, false) < 0.95
            {
                continue;
            }
            let x = xs.partition_point(|&n| n <= cx(q));
            let y = group.partition_point(|r| r.y() <= cy(q));
            if x > 0 && y > 0 && x < xs.len() && y < group.len() {
                let n = cells.entry((x, y)).or_insert(0);
                *n += 1;
                if *n >= 2 {
                    xcols.insert(x);
                    yrows.insert(y);
                }
            }
        }
        if xcols.len() >= 3
            && yrows.len() >= 3
            && let Some(crop) = geo::clip(
                Some(rails.iter().fold(b, |r, v| geo::union_pair(r, v.bbox))),
                s.size,
            )
        {
            output.push(serde_json::json!({"type":"image","bbox":crop,"angle":0,"content":""}))
        }
    }
    output
}
