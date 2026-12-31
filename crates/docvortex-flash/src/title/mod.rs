//! 识别标题时保留来源、版面和字体角色，显式标题与普通强调文字分开处理。
use super::*;
mod protect;
pub(crate) use protect::{equations, non_titles};
pub(crate) mod numbered;
pub(crate) use numbered::classify;
impl Item {
    /// 优先使用经过几何校准的字高，替代仅在正文判断中生效的样式选择。
    pub(crate) fn canonical(&self, b: Box4) -> f64 {
        if self.em_height > 0. {
            self.em_height.max(0.1)
        } else {
            self.height(b)
        }
    }
    /// 兼容 PDFium 对粗体字重和字体样式位的多种记录方式。
    pub(crate) fn bold(&self) -> bool {
        let (name, flags) = self
            .font_signature
            .as_ref()
            .map_or(("", 0), |(n, f)| (n.as_str(), *f));
        inline::detection::bold_metadata(name, flags, self.dominant_font_weight)
    }
    /// 标题准入时排除中心点已在图形、表格或其他固定容器内的行。
    pub(crate) fn enclosed(&self, containers: &[Box4]) -> bool {
        containers
            .iter()
            .any(|&b| geo::contains(b, geo::center(self.bbox)))
    }
    /// 复原被错误识别为标题的普通文字，保留明确的其他语义。
    pub(crate) fn suppress(&mut self) {
        self.title_suppressed = true;
        if self.semantic_type.as_deref() == Some("paragraph_title") {
            self.semantic_type = None;
            self.structural_title = false;
            self.explicit_section_title = false;
            self.title_band_id = None
        }
    }
    /// 数字与罗马编号的分片共享首行身份。
    fn section(&mut self, id: i64) {
        self.semantic_type = Some("paragraph_title".into());
        self.structural_title = true;
        self.explicit_section_title = true;
        self.title_band_id = Some(id);
        self.title_suppressed = false;
    }
}
/// 大小写判断需至少一个有大小写属性的字符。
fn upper(t: &str) -> bool {
    t.chars().any(ucd::is_upper)
        && !t
            .chars()
            .any(|c| ucd::is_lower(c) || ucd::category(c) == "Lt")
}
/// 区分多级编号前缀，最后一级接受全部 Unicode 十进制数字。
fn counter(t: &str) -> (&str, num_bigint::BigUint) {
    let (head, num) = t.rsplit_once('.').unwrap_or(("", t));
    (
        head,
        num.chars().fold(num_bigint::BigUint::default(), |n, c| {
            n * 10u8 + ucd::decimal_value(c).unwrap_or_default()
        }),
    )
}
pub(crate) mod display;
pub(crate) mod native;
pub(crate) mod prose;
/// 对一组标题片段分配独立的段落组及首个来源编号。
fn band(lines: &mut [Item], ids: &[usize]) {
    let Some(n) = ids.iter().map(|&i| lines[i].source_index).min() else {
        return;
    };
    let group = new_group(lines);
    for &i in ids {
        lines[i].section(n);
        lines[i].paragraph_group = Some(group)
    }
}
/// 分配不与现存分组冲突的新编号。
pub(crate) fn new_group(lines: &[Item]) -> i64 {
    lines
        .iter()
        .filter_map(|l| l.paragraph_group)
        .max()
        .map_or(0, |v| v + 1)
}
/// 将正文连片标记为不可再提升的普通段落。
fn mark(lines: &mut [Item], indices: impl IntoIterator<Item = usize>, group: i64) {
    for i in indices {
        let l = &mut lines[i];
        l.semantic_type = Some("text".into());
        l.title_suppressed = true;
        l.paragraph_group = Some(group)
    }
}
/// 对视觉行以页面上缘和左缘稳定排序。
fn sorted(lines: &[Item], ids: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let mut out = ids.into_iter().collect::<Vec<_>>();
    out.sort_by(|&a, &b| {
        let a = lines[a].bbox;
        let b = lines[b].bbox;
        a[1].total_cmp(&b[1]).then_with(|| a[0].total_cmp(&b[0]))
    });
    out
}
/// 取同一行的片段外框。
fn bounds(lines: &[Item], ids: &[usize]) -> Box4 {
    union(ids.iter().map(|&i| lines[i].bbox)).unwrap()
}
/// 计算版面框中心的横坐标。
fn cx(b: Box4) -> f64 {
    geo::center(b)[0]
}
/// 计算版面框中心的纵坐标。
fn cy(b: Box4) -> f64 {
    geo::center(b)[1]
}
/// 统计完整拉丁词，用于区分语句和短标签。
fn words(text: &str) -> usize {
    re!(r"\b[A-Za-z]{2,}\b").find_iter(text).count()
}
/// 计数统一汉字及扩展 A 范围。
pub(crate) fn han(text: &str) -> usize {
    text.chars()
        .filter(|c| ('\u{3400}'..='\u{9fff}').contains(c))
        .count()
}

pub(crate) mod profile;
pub(crate) use profile::{Body, BodyStyle, Lane, Slot};
pub(crate) mod lane;
pub(crate) mod prototype;
pub(crate) use prototype::Titles;
/// 两个非空字体签名共享去掉子集前缀的字体族时可作为同一种正文字体。
fn shared(a: &Option<lines::Signature>, b: &Option<lines::Signature>) -> bool {
    a.as_ref()
        .and_then(|v| lines::family(&v.0))
        .is_some_and(|f| b.as_ref().and_then(|v| lines::family(&v.0)).as_ref() == Some(&f))
}
/// 识别图内的行；调用者必须先把图框和文字转到相同方向。
fn inside(b: Box4, boxes: &[Box4]) -> bool {
    boxes.iter().any(|&v| geo::contains(v, geo::center(b)))
}
/// 短于图形且贴近其上下边的行需要进一步排除题注。
fn near(b: Box4, boxes: &[Box4], em: f64) -> bool {
    boxes.iter().any(|&v| {
        geo::axis_overlap(b, v, 0, true) >= 0.35
            && b[2] - b[0] <= 0.8 * (v[2] - v[0]).max(0.1)
            && (b[1] - v[3]).max(v[1] - b[3]).max(0.) <= 2. * em
    })
}
pub(crate) mod document;
pub(crate) mod pages;
pub(crate) mod panels;
pub(crate) mod sections;
pub(crate) mod tails;
