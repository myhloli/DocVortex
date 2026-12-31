//! 页面文字的中间记录。来源编号在原生行建立后冻结，视觉排序与来源排序可以不同。
use super::*;
use docvortex_core::{statistics, text_pipeline as pipeline};
use docvortex_pdf::text::{properties, text_records};
mod visual;
pub(crate) use visual::{items, runs};
pub type Signature = (String, i32);
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    pub text: String,
    pub bbox: Box4,
    pub angle: i32,
    pub source_index: i64,
    pub source_bbox: Option<Box4>,
    pub ink_bbox: Option<Box4>,
    pub baseline: Option<f64>,
    pub em_height: f64,
    pub geometry_state: String,
    pub geometry_confidence: f64,
    pub split_y_candidate: bool,
    pub chars: Vec<Char>,
    pub visual_row_id: Option<usize>,
    pub run_index: usize,
    pub effective_height: f64,
    pub font_signature: Option<Signature>,
    pub font_coverage: f64,
    pub dominant_font_weight: Option<f64>,
    pub median_glyph_width: Option<f64>,
    pub leading_emphasis_width: Option<f64>,
    pub leading_typography_width: Option<f64>,
    pub split_from_row: bool,
    pub preserve_split_boundary: bool,
    pub semantic_type: Option<String>,
    pub restored_inline_cluster: bool,
    pub compact_formula_cluster: bool,
    pub formula_candidate_only: bool,
    pub inline_math_regions: Vec<Box4>,
    pub paragraph_terminal: bool,
    pub native_typographic_scale: Option<f64>,
    #[serde(skip)]
    pub caption_start: bool,
    #[serde(skip)]
    pub interior_scripts: Vec<(usize, ScriptRole)>,
    #[serde(skip)]
    pub style_scale_repaired: bool,
    #[serde(skip)]
    pub paragraph_formula_context: bool,
    #[serde(skip)]
    pub native_math_words: HashSet<String>,
    #[serde(skip)]
    pub edge_fonts: (Option<Signature>, Option<Signature>),
    #[serde(skip)]
    pub native_title_label_left: Option<f64>,
    #[serde(skip)]
    pub paragraph_group: Option<i64>,
    #[serde(skip)]
    pub title_band_id: Option<i64>,
    #[serde(skip)]
    pub structural_title: bool,
    #[serde(skip)]
    pub explicit_section_title: bool,
    #[serde(skip)]
    pub title_suppressed: bool,
    #[serde(skip)]
    pub native_cjk_style: Option<(String, i32, f64, f64)>,
    #[serde(skip)]
    pub reference_start: Option<bool>,
    #[serde(skip)]
    pub footnote_marker_start: bool,
    #[serde(skip)]
    pub note_marker_value: Option<String>,
    #[serde(skip)]
    pub numbered_heading_start: bool,
    #[serde(skip)]
    pub wrapped_title_parts: Option<Box<[Item; 2]>>,
    #[serde(skip)]
    pub layout_glyph_ranges: Vec<[usize; 2]>,
    #[serde(skip)]
    pub numbered_run_in_lead: bool,
    #[serde(skip)]
    pub attested_hyphen_tails: std::collections::BTreeSet<String>,
    #[serde(skip)]
    pub two_line_run_in_candidate: bool,
    #[serde(skip)]
    pub numbered_run_in_start: bool,
    #[serde(skip)]
    pub starts_lowercase: bool,
    #[serde(skip)]
    pub paint_samples: Vec<usize>,
    #[serde(skip)]
    pub dominant_rgb: Option<[u32; 3]>,
}
/// 去掉 PDF 字体子集前缀和族名中的非语义分隔符。
pub fn family(name: &str) -> Option<String> {
    let bytes = name.as_bytes();
    let text = if bytes.get(6) == Some(&b'+') && bytes[..6].iter().all(u8::is_ascii_uppercase) {
        &name[7..]
    } else {
        name
    };
    let s: String = text
        .chars()
        .filter(|c| !ucd::is_space(*c) && !matches!(c, '_' | '-'))
        .collect();
    (!s.is_empty()).then(|| docvortex_common::assets::folded_path(&s))
}
#[derive(Default)]
struct Fonts {
    ids: HashMap<Signature, usize>,
    signatures: Vec<Signature>,
    families: Vec<Option<usize>>,
    names: HashMap<String, usize>,
}
impl Fonts {
    /// 字体签名和字体族分别编号，重复出现的字号差异不影响字体身份。
    fn get(&mut self, c: &Char) -> (Option<usize>, Option<f64>) {
        let f = &c.font;
        if f.name.is_empty() {
            return (None, None);
        }
        let key = (f.name.clone(), f.flags);
        let id = *self.ids.entry(key).or_insert_with_key(|key| {
            let next = self.names.len();
            self.families
                .push(family(&key.0).map(|s| *self.names.entry(s).or_insert(next)));
            self.signatures.push(key.clone());
            self.signatures.len() - 1
        });
        (Some(id), (f.weight > 0).then_some(f.weight as f64))
    }
}
/// 字形级别保留可打印的非空白成员；空串的可打印属性与固定 UCD 一致。
pub fn printable(s: &str) -> bool {
    s.chars().all(ucd::is_printable) && (s.is_empty() || !s.chars().all(ucd::is_space))
}
impl Item {
    /// 在初次建立行时保留不可变的来源框，后续主体可重新聚合。
    pub fn new(text: String, bbox: Box4, angle: i32, source_index: i64, chars: Vec<Char>) -> Self {
        let mut item = Self {
            text,
            bbox,
            angle,
            source_index,
            chars,
            source_bbox: Some(bbox),
            geometry_state: "healthy".into(),
            geometry_confidence: 1.,
            ..Self::default()
        };
        item.refresh_marker();
        item
    }
    /// 仅在原始行构造或重建文字后更新数字脚注和编号标题特征。
    pub(crate) fn refresh_marker(&mut self) {
        static NUMBER: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^\d+(?:\.\d+)*\.?(?:\s|$)\S").unwrap());
        let marker = self.text.trim_matches(ucd::is_space);
        self.note_marker_value = ((1..=3).contains(&marker.chars().count())
            && marker.chars().all(ucd::is_digit))
        .then(|| marker.to_owned());
        self.numbered_heading_start = NUMBER.is_match(marker)
    }
    /// 当前行在局部转正页面中的视觉框。
    pub fn local(&self, size: Size) -> Box4 {
        geo::rotate(self.bbox, size, self.angle)
    }
    /// 非法或缺失字号时使用已测量的视觉高度。
    pub fn scale(&self) -> f64 {
        self.native_typographic_scale
            .filter(|x| x.is_finite() && *x > 0.)
            .or_else(|| pipeline::typographic_scale(self.chars.iter().map(|v| v.font.size)))
            .unwrap_or_else(|| {
                if self.em_height != 0. {
                    self.em_height
                } else {
                    self.effective_height
                }
                .max(0.1)
            })
    }
    /// 合并后局部重测排版统计，几何框裁到页面且按文字方向转正。
    fn measure(&self, size: Size) -> Result<(statistics::Typography, Fonts)> {
        let mut fonts = Fonts::default();
        let mut boxes = vec![];
        let mut ids = vec![];
        let mut weights = vec![];
        for c in &self.chars {
            let bbox = if printable(&c.text) {
                geo::clip(geo::normalize(Some(c.bbox.0), false), size)
                    .map(|b| geo::rotate(b, size, self.angle))
            } else {
                None
            };
            let (id, weight) = if bbox.is_some() {
                fonts.get(c)
            } else {
                (None, None)
            };
            boxes.push(bbox);
            ids.push(id);
            weights.push(weight);
        }
        let b = self.local(size);
        let t =
            statistics::typography(boxes, ids, weights, &fonts.families, (b[3] - b[1]).max(0.1))
                .ok_or_else(|| invalid("native typography rejected line records"))?;
        Ok((t, fonts))
    }
    /// 根据整行末尾引用数字和实际大小决定是否是语句终点。
    pub fn terminal(&self) -> bool {
        let refs =
            match pipeline::terminal_references(&self.text, &properties([self.text.as_str()])) {
                None => return false,
                Some(0) => return true,
                Some(n) => n,
            };
        let axis = usize::from(!matches!(self.angle, 90 | 270));
        let sizes: Vec<_> = self
            .chars
            .iter()
            .filter(|c| !c.text.trim_matches(ucd::is_space).is_empty())
            .map(|c| c.bbox[axis + 2] - c.bbox[axis])
            .collect();
        pipeline::small_references(&sizes, refs)
    }
    /// 应用整行或视觉片段的预计算指标，不覆盖之前已经测定的原始字号基准。
    fn apply(&mut self, t: statistics::Typography, signatures: &[Signature]) {
        let (h, w, winner, coverage, weight, emphasis, typography) = t;
        self.effective_height = h;
        if self.em_height <= 0. {
            self.em_height = h
        }
        self.median_glyph_width = w;
        self.font_signature = winner.map(|i| signatures[i].clone());
        self.font_coverage = coverage;
        self.dominant_font_weight = weight;
        self.leading_emphasis_width = emphasis;
        self.leading_typography_width = typography;
    }
    /// 所有新组成的行重新计算字体与句末证据。
    pub fn fill(&mut self, size: Size) -> Result<()> {
        let (t, fonts) = self.measure(size)?;
        self.apply(t, &fonts.signatures);
        self.paragraph_terminal = self.terminal();
        Ok(())
    }
    /// 视觉行顺序优先，缺少行号的项目保留在已有各行之后。
    pub fn key(&self) -> (usize, usize) {
        (self.visual_row_id.unwrap_or(usize::MAX), self.run_index)
    }
}
use docvortex_core::median;
pub(crate) mod lanes;
pub(crate) mod merge;
pub use merge::merge_text_line_clusters;
impl Item {
    /// 经过校正的正文使用 em，普通正文按有效行高回退到排版框高度。
    pub fn height(&self, b: Box4) -> f64 {
        if self.style_scale_repaired && self.em_height > 0. {
            self.em_height
        } else if self.effective_height != 0. {
            self.effective_height
        } else {
            b[3] - b[1]
        }
        .max(0.1)
    }
    /// 主字体覆盖率不足时仅凭明显字重差异拆开标题。
    pub fn title_compatible(&self, r: &Self) -> bool {
        !(self.font_signature.is_some()
            && r.font_signature.is_some()
            && self.font_signature != r.font_signature
            && self.font_coverage >= 0.75
            && r.font_coverage >= 0.75
            || self.weight_conflict(r))
    }
    /// 字重的绝对与相对差异需要同时达到阈值。
    pub fn weight_conflict(&self, r: &Self) -> bool {
        self.dominant_font_weight
            .zip(r.dominant_font_weight)
            .is_some_and(|(x, y)| (x - y).abs() >= 100. && x.max(y) >= 1.15 * x.min(y))
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Row<'a> {
    pub line: &'a Item,
    pub b: Box4,
    pub h: f64,
    pub i: usize,
}
impl<'a> Row<'a> {
    /// 为局部排版保留原始数组索引和转正后的几何。
    pub fn at(i: usize, line: &'a Item, size: Size) -> Self {
        let b = line.local(size);
        Self {
            i,
            line,
            b,
            h: line.height(b),
        }
    }
    /// 同高时按左边和来源行顺序稳定排序。
    pub fn cmp(&self, r: &Self) -> std::cmp::Ordering {
        (self.b[1], self.b[0], self.line.source_index)
            .partial_cmp(&(r.b[1], r.b[0], r.line.source_index))
            .unwrap_or(std::cmp::Ordering::Equal)
    }
    /// 还原的二维分式簇按真实下边界计算行距，普通行按有效行高计算。
    pub fn gap(self, r: Self) -> f64 {
        if self.line.restored_inline_cluster {
            (r.b[1] - self.b[3]).max(-0.25 * self.h)
        } else {
            r.b[1] - (self.b[1] + self.h)
        }
    }
    /// 取得局部视觉宽度。
    pub fn width(self) -> f64 {
        self.b[2] - self.b[0]
    }
}
/// 分别按四个排版方向组织原行，不改变方向内的输入次序。
pub(crate) fn oriented(lines: &[Item], size: Size) -> BTreeMap<i32, Vec<Row<'_>>> {
    let mut m = BTreeMap::<_, Vec<_>>::new();
    for (i, l) in lines.iter().enumerate() {
        m.entry(l.angle).or_default().push(Row::at(i, l, size))
    }
    m
}
pub(crate) mod direction;
/// 裸几何入口先排除完整斜行，原生快照直接使用同页自有记录。
pub(crate) fn build(
    chars: &[Char],
    size: Size,
    rotation: i32,
    angles: &[f64],
    snapshot: bool,
) -> Result<Vec<Item>> {
    let selected = if snapshot && !angles.is_empty() {
        std::borrow::Cow::Borrowed(chars)
    } else {
        direction::filter(chars, rotation)
    };
    items(&runs(&selected, size, rotation, angles)?, &selected, size)
}
impl Item {
    /// 获取安全的墨迹框，在几何修复前使用原视觉框。
    pub(crate) fn ink(&self) -> Box4 {
        self.ink_bbox.unwrap_or(self.bbox)
    }
    /// 只含 Unicode 空白字符的行不提供内容支持。
    pub(crate) fn blank(&self) -> bool {
        self.text.chars().all(ucd::is_space)
    }
}
impl Item {
    /// 原始墨迹外扩一像素并裁入实际页面；无墨迹时由调用位置选择普通行框。
    pub(crate) fn tight_output(&self, size: Size) -> Option<Box4> {
        geo::clip(
            Some(expand(geo::normalize(self.ink_bbox, false)?, 1.)),
            size,
        )
    }
    /// 两个签名都能确定字体族时才视作同族。
    pub(crate) fn same_family(&self, other: &Item) -> bool {
        let Some(a) = self.font_signature.as_ref().and_then(|v| family(&v.0)) else {
            return false;
        };
        other
            .font_signature
            .as_ref()
            .and_then(|v| family(&v.0))
            .is_some_and(|b| a == b)
    }
}
/// 诊断开启时记录实际认领的原始字形。已释放文字内容的行使用保留区间。
pub(crate) fn retain_members<'a>(
    block: &mut serde_json::Value,
    lines: impl Iterator<Item = &'a Item>,
    enabled: bool,
) {
    if !enabled {
        return;
    }
    let ranges = block
        .get("_layout_glyph_ranges")
        .and_then(|v| serde_json::from_value::<Vec<[usize; 2]>>(v.clone()).ok())
        .unwrap_or_default();
    let merged = combined(ranges, lines);
    if !merged.is_empty() {
        block["_layout_glyph_ranges"] = serde_json::json!(merged)
    }
}
/// 合并压缩后的区间与尚未释放的字形，按原索引去重，并保持半开区间连续。
pub(crate) fn combined<'a>(
    mut ranges: Vec<[usize; 2]>,
    lines: impl IntoIterator<Item = &'a Item>,
) -> Vec<[usize; 2]> {
    for l in lines {
        if l.layout_glyph_ranges.is_empty() {
            ranges.extend(tagged::ranges(l.chars.iter().filter_map(tagged::glyph)))
        } else {
            ranges.extend_from_slice(&l.layout_glyph_ranges)
        }
    }
    ranges.sort_unstable();
    let mut merged: Vec<[usize; 2]> = vec![];
    for [a, b] in ranges {
        if let Some(last) = merged.last_mut()
            && last[1] >= a
        {
            last[1] = last[1].max(b)
        } else {
            merged.push([a, b])
        }
    }
    merged
}

/// 合并真实字墨框，缺测的行仍参与并集，整组缺测时保留原始边界。
pub(crate) fn tight_group<'a>(
    items: impl IntoIterator<Item = &'a Item>,
    size: Size,
) -> Option<Box4> {
    let mut changed = false;
    let b = union(items.into_iter().map(|l| {
        let v = l.tight_output(size);
        changed |= v.is_some();
        v.unwrap_or(l.bbox)
    }));
    b.filter(|_| changed)
}
impl Item {
    /// 仅在没有缓存且有真实字形时计算中位字宽，不改动原行的其他排版特征。
    pub(crate) fn glyph_width(&self, size: Size) -> Result<Option<f64>> {
        if self.median_glyph_width.is_none() && !self.chars.is_empty() {
            Ok(self.measure(size)?.0.1)
        } else {
            Ok(self.median_glyph_width)
        }
    }
}
/// 把公式或图内标签同一行的多个片段按局部横坐标拼接，保留一至八个几何空格。
pub(crate) fn visual_row(mut parts: Vec<(&Item, Box4)>, size: Size) -> Result<String> {
    parts.sort_by(|(l, a), (r, b)| {
        a[0].total_cmp(&b[0])
            .then(a[1].total_cmp(&b[1]))
            .then(l.source_index.cmp(&r.source_index))
    });
    let Some((l, _)) = parts.first() else {
        return Ok(String::new());
    };
    let mut text = l.text.trim_matches(ucd::is_space).to_owned();
    for pair in parts.windows(2) {
        let (l, a) = pair[0];
        let (r, b) = pair[1];
        let gap = b[0] - a[2];
        let em = l.height(a).max(r.height(b));
        if gap > (0.2 * em).max(0.5) {
            let cell = match (l.glyph_width(size)?, r.glyph_width(size)?) {
                (Some(x), Some(y)) => (x + y) / 2.,
                (Some(x), _) | (_, Some(x)) => x,
                _ => (0.5 * em).max(1.),
            };
            text.extend(std::iter::repeat_n(
                ' ',
                (gap / cell).round_ties_even().clamp(1., 8.) as usize,
            ))
        }
        text.push_str(r.text.trim_matches(ucd::is_space))
    }
    Ok(text.trim_matches(ucd::is_space).into())
}
