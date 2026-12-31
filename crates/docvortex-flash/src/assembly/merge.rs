//! 块级合并共享坐标、栏位和行成员管理；每轮按首个输入位置输出合并块。
use super::*;
pub(super) const MATH: &str = "_recovered_inline_math_fragments";
pub(super) const CONTEXT: &str = "_paragraph_formula_context";
/// 读一个已验证的内部框，不把缺失局部框视作页面原点。
pub(crate) fn bounds(v: &Value) -> Option<Box4> {
    if v.as_array()?.len() != 4 {
        return None;
    }
    Some([
        v[0].as_f64()?,
        v[1].as_f64()?,
        v[2].as_f64()?,
        v[3].as_f64()?,
    ])
}
/// 取得框的实际横向长度。
pub(crate) fn width(b: Box4) -> f64 {
    b[2] - b[0]
}
/// 矩形的实际纵向长度。
pub(crate) fn depth(b: Box4) -> f64 {
    b[3] - b[1]
}
/// 两块的纵向净距；相交时为零。
pub(crate) fn vertical(a: Box4, b: Box4) -> f64 {
    (a[1].max(b[1]) - a[3].min(b[3])).max(0.)
}
/// 对齐物理框时极窄行按十分之一点估算。
pub(crate) fn overlap(a: Box4, b: Box4) -> f64 {
    geo::axis_overlap(a, b, 1, false) / depth(a).min(depth(b)).max(0.1)
}
impl Assembled {
    /// 读取可选行属性数组，缺失时按空序列处理。
    pub(crate) fn array(&self, k: &str) -> &[Value] {
        self.value[k].as_array().map_or(&[], Vec::as_slice)
    }
    /// 仅计算实际存在的局部行，不从来源成员重新猜测。
    pub(crate) fn count(&self) -> usize {
        self.array("_local_line_bboxes").len()
    }
    /// 本次排版方向下的行序列。
    pub(crate) fn local_rows(&self) -> impl DoubleEndedIterator<Item = Box4> + '_ {
        self.array("_local_line_bboxes").iter().filter_map(bounds)
    }
    /// 获取有排版证据的组件首行。
    pub(crate) fn first(&self) -> Box4 {
        self.local_rows().next().expect("component first row")
    }
    /// 获取有排版证据的组件尾行。
    pub(super) fn last(&self) -> Box4 {
        self.local_rows().next_back().expect("component last row")
    }
    /// 保留首行的上下顺序，横向相同时沿用输入次序。
    pub(super) fn key(&self) -> [f64; 2] {
        let b = self.first();
        [b[1], b[0]]
    }
    /// 将角度转换到平面排版坐标的四个方向。
    pub(crate) fn direction(&self) -> i32 {
        self.angle().rem_euclid(360)
    }
    /// 四分之一圈旋转后原页高即为行方向宽度。
    pub(super) fn page_width(&self, size: Size) -> f64 {
        size[usize::from(matches!(self.direction(), 90 | 270))]
    }
    /// 行高统计仅使用非空正数。
    pub(crate) fn heights(&self) -> impl Iterator<Item = f64> + '_ {
        self.array("_line_heights")
            .iter()
            .filter_map(Value::as_f64)
            .filter(|&v| v > 0.)
    }
    /// 优先使用各行高度中位数，合成组件没有行高信息时用调用方提供的值。
    pub(crate) fn em(&self, default: f64) -> f64 {
        let hs = self.heights().collect::<Vec<_>>();
        if hs.is_empty() { default } else { median(hs) }
    }
    /// 两个组件的联合字高用于比较字体和边界间距。
    pub(super) fn pair_height(&self, b: &Self) -> Option<f64> {
        let hs = self.heights().chain(b.heights()).collect::<Vec<_>>();
        (!hs.is_empty()).then(|| median(hs))
    }
    /// 返回显式声明的局部栏区间，忽略退化区间。
    pub(crate) fn declared(&self) -> Option<Size> {
        let v = self.array("_lane_interval");
        if v.len() != 2 {
            return None;
        }
        let (x, y) = (v[0].as_f64()?, v[1].as_f64()?);
        (y > x).then_some([x, y])
    }
    /// 只有明确属于单栏的组件可依赖栏宽。
    pub(crate) fn interval(&self) -> Option<Size> {
        if self.value["_lane_is_span"] == false {
            self.declared()
        } else {
            None
        }
    }
    /// 两端都相符的栏取较窄宽度作为共同尺度。
    pub(super) fn compatible_width(&self, other: &Self, h: f64) -> Option<f64> {
        let ([x, y], [u, v]) = (self.interval()?, other.interval()?);
        ((x - u).abs() <= 0.75 * h && (y - v).abs() <= 0.75 * h).then_some((y - x).min(v - u))
    }
    /// 跨栏、普通栏和未知栏分别匹配，不在不同角色间传播分组。
    pub(super) fn same_lane(&self, r: &Self, h: f64) -> bool {
        match (
            self.value["_lane_is_span"].as_bool(),
            r.value["_lane_is_span"].as_bool(),
        ) {
            (None, None) | (Some(true), Some(true)) => true,
            (Some(false), Some(false)) => self.compatible_width(r, h).is_some(),
            _ => false,
        }
    }
    /// 仅在两端都存在可靠字体集合时识别冲突。
    pub(crate) fn font_conflict(&self, b: &Self) -> bool {
        let (x, y) = (self.array("_font_signatures"), b.array("_font_signatures"));
        !x.is_empty() && !y.is_empty() && !x.iter().any(|s| y.contains(s))
    }
}
/// 连接通道中其他段落的首行不可越过。
pub(super) fn skips(blocks: &[Assembled], i: usize, j: usize, h: f64) -> bool {
    let (a, b) = (blocks[i].last(), blocks[j].first());
    let corridor = [
        a[0].min(b[0]),
        cy(a).min(cy(b)),
        a[2].max(b[2]),
        cy(a).max(cy(b)),
    ];
    blocks.iter().enumerate().any(|(k, v)| {
        k != i
            && k != j
            && v.local_rows().next().is_some_and(|r| {
                cy(r) > corridor[1] + 0.1 * h
                    && cy(r) < corridor[3] - 0.1 * h
                    && geo::axis_overlap(corridor, r, 0, true) >= 0.2
            })
    })
}
/// 正文按组件首行顺序拼接；同行符号与正文的连接保留视觉空格。
pub(crate) fn group(blocks: &[Assembled], indices: &[usize], spaces: bool) -> Assembled {
    let mut ids = indices.to_vec();
    ids.sort_by(|&i, &j| {
        if spaces {
            blocks[i].bbox()[0].total_cmp(&blocks[j].bbox()[0])
        } else {
            blocks[i].key().partial_cmp(&blocks[j].key()).unwrap()
        }
    });
    let parts = ids.iter().map(|&i| &blocks[i]);
    let mut value = blocks[ids[0]].value.clone();
    value["bbox"] = json!(union(parts.clone().map(Assembled::bbox)));
    let texts = parts.clone().map(Assembled::text);
    value["content"] = json!(if spaces {
        texts
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        join(texts)
    });
    value["_visual_row_ids"] = json!(
        parts
            .clone()
            .flat_map(|v| v.array("_visual_row_ids"))
            .filter_map(Value::as_u64)
            .collect::<BTreeSet<_>>()
    );
    value["_single_run_row_id"] = Value::Null;
    let members = parts
        .clone()
        .flat_map(|v| &v.members)
        .cloned()
        .collect::<Vec<_>>();
    if members.is_empty() {
        value["_text_lines"] = json!([]);
    }
    for key in [
        "_local_line_bboxes",
        "_local_output_line_bboxes",
        "_line_heights",
        "_inline_math_regions",
    ] {
        value[key] = Value::Array(parts.clone().flat_map(|v| v.array(key)).cloned().collect());
    }
    for key in ["_output_bbox_repaired", CONTEXT] {
        value[key] = json!(parts.clone().any(|v| v.flag(key)));
    }
    let fonts = parts
        .flat_map(|v| v.array("_font_signatures"))
        .filter_map(|s| Some((s[0].as_str()?, s[1].as_i64()?)))
        .collect::<BTreeSet<_>>();
    value["_font_signatures"] = json!(fonts);
    Assembled { value, members }
}
#[derive(Default)]
pub(super) struct Merges {
    pub used: BTreeSet<usize>,
    pub replacements: BTreeMap<usize, Assembled>,
}
impl Merges {
    /// 用共同的最小位置登记替换项并认领所有成员。
    pub fn insert(&mut self, ids: &[usize], b: Assembled) {
        self.replacements.insert(*ids.iter().min().unwrap(), b);
        self.used.extend(ids);
    }
    /// 未被合并的块按原顺序移动，避免为长文档复制字符。
    pub fn finish(mut self, blocks: Vec<Assembled>) -> Vec<Assembled> {
        if self.used.is_empty() {
            return blocks;
        }
        blocks
            .into_iter()
            .enumerate()
            .filter_map(|(i, b)| {
                if self.used.contains(&i) {
                    self.replacements.remove(&i)
                } else {
                    Some(b)
                }
            })
            .collect()
    }
}
