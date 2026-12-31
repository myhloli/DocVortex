//! 图表、脚注编号与正文引用的共同判定。规范化只用于匹配，输出保留原文。
use super::*;
use unicode_normalization::UnicodeNormalization;

/// 去掉兼容宽度，防止圈号或罗马数字被误截。
pub(crate) fn normalized(s: &str) -> String {
    s.nfkc()
        .collect::<String>()
        .trim_matches(ucd::is_space)
        .to_string()
}
/// 编号后紧接谓词、并列连接词或小写英文时按正文引用处理。
fn reference(tail: &str) -> bool {
    static SUB: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[（(][^）)]+[）)]\s*(?:[、,，]|和|及|与)").unwrap());
    static TAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:[,;]|and\b|or\b|&|shows?\b|illustrates?\b|presents?\b|depicts?\b|demonstrates?\b|lists?\b|summari[sz]es?\b|reports?\b|compares?\b|provides?\b|is\b|are\b|was\b|were\b|has\b|have\b|can\b|[，；、]|和|及|与|为|是|展示|显示|给出|说明|列出|分别|可见|表明|描述|呈现|汇总|所示|中(?:的|为)?)").unwrap()
    });
    let tail = tail.trim_start_matches(ucd::is_space);
    let Some(c) = tail.chars().next() else {
        return false;
    };
    SUB.is_match(tail)
        || (!".:：-–—()[]（）".contains(c) && (TAIL.is_match(tail) || c.is_ascii_lowercase()))
}
/// 中英文标号共享同一数字规则，英文标签之后必须有分隔符或十进制起始位。
fn identifier(s: &str) -> Option<(&str, &str)> {
    static START: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:(fig(?:ure)?|tab(?:le)?|alg(?:orithm)?|listing|chart|scheme|diagram)|程序清单|图表|表格|算法|图|表)").unwrap()
    });
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:(?:[A-Z]\s*[.-]?\s*)?\d+(?:\s*[-./–—]\s*[A-Z]?\d+)*[A-Z]?|[IVXLCDM]+|[零〇一二三四五六七八九十百千两]+)").unwrap()
    });
    let m = START.captures(s)?;
    let mut rest = &s[m[0].len()..];
    if m.get(1).is_some() {
        if !rest.starts_with(|c: char| c == '.' || ucd::is_space(c) || c.is_ascii_digit()) {
            return None;
        }
        rest = rest.strip_prefix('.').unwrap_or(rest)
    }
    rest = rest.trim_start_matches(ucd::is_space);
    let number = NUMBER.find(rest)?;
    Some((number.as_str(), &rest[number.end()..]))
}
/// 确认有编号且不构成正文引用的独立图表标题。
pub(crate) fn strong(s: &str) -> bool {
    identifier(&normalized(s)).is_some_and(|(_, t)| !reference(t))
}
/// 标注必须在冒号之后存在正文，避免单独的来源标题误绑到图表上。
pub(crate) fn footnote(text: &str) -> bool {
    re!(r"(?is)^\s*(?:source(?:s|\(s\))?|data\s+source|note(?:s|\(s\))?|资料来源|数据来源|来源|注|备注)\s*[:：]\s*\S").is_match(text)
}

use assembly::merge::{depth, group, overlap, vertical, width};
use serde_json::json;
use std::collections::BTreeSet;
mod bands;
pub(crate) use bands::recover;
/// 投影中心采用转正后的物理框。
fn cx(b: Box4) -> f64 {
    geo::center(b)[0]
}
/// 以物理高度中心比较跨图注行。
fn cy(b: Box4) -> f64 {
    geo::center(b)[1]
}
/// 除显式注释标签外，还接受带来源的定义、作者年份以及改编出处。
pub(crate) fn strong_note(s: &str) -> bool {
    let s = normalized(s);
    footnote(&s)||re!(r"(?is)^[A-Za-z][A-Za-z0-9 -]{0,30}\s*=\s*\S.+?\s+Source(?:s)?\s*:\s*\S").is_match(&s)
        ||re!(r"^\(?[A-Z][A-Za-z’'-]+\s+(?:(?:and|&)\s+[A-Z][A-Za-z’'-]+\s+|et\s+al\.?\s+)?[12]\d{3}\)?\.?$").is_match(&s)
        ||re!(r"(?i)^(?:table|figure)\s+(?:adapted|reprinted|reproduced)\s+from\s+\S").is_match(&s)
}
/// 允许实际首行框从原始行收紧到可见字形，但必须双轴对齐。
fn confirmed(a: Box4, row: Option<Box4>) -> bool {
    row.is_some_and(|b| {
        geo::axis_overlap(a, b, 0, true) >= 0.85
            && geo::axis_overlap(a, b, 1, true) >= 0.85
            && (cy(a) - cy(b)).abs() <= 0.45 * depth(a).max(depth(b))
    })
}
/// 只在原题名正文、位置唯一且图位没有另一内容块时补回延期的位图。
pub(crate) fn materialize(
    blocks: &mut Vec<Assembled>,
    size: Size,
    captions: &[(Box4, (Box4, String))],
) {
    for &(b, (row, ref text)) in captions {
        let mut candidates = blocks.iter().filter(|v| {
            matches!(v.kind(), "text" | "caption" | "paragraph_title")
                && v.direction() == 0
                && v.text().split_whitespace().eq(text.split_whitespace())
                && confirmed(row, v.first_local(size, 0))
        });
        if candidates.next().is_none() || candidates.next().is_some() {
            continue;
        }
        let mut owners = blocks
            .iter()
            .enumerate()
            .filter(|(_, v)| geo::overlap(v.bbox(), b, true) > 0.05);
        let i = if let Some((i, v)) = owners.next() {
            if owners.next().is_some() || v.kind() != "image" || v.bbox() != b {
                continue;
            }
            i
        } else {
            blocks.push(Assembled::plain(
                json!({"type":"image","bbox":b,"angle":0,"content":""}),
            ));
            blocks.len() - 1
        };
        blocks[i].value["_confirmed_raster_caption_rows"] = json!([[row, false]]);
    }
}

use indexmap::IndexMap;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Caption,
    Footnote,
}
use Kind::*;
#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Above,
    Below,
    Left,
    Right,
}
use Direction::*;
type Kinds = IndexMap<usize, Kind>;
type Relations = IndexMap<usize, Relation>;
struct Parent {
    ids: Vec<usize>,
    angle: i32,
    b: Box4,
    numeric: bool,
}
#[derive(Copy, Clone)]
struct Relation {
    parent: usize,
    dir: Direction,
    gap: f64,
    projection: f64,
    coverage: f64,
    offset: f64,
}
impl Relation {
    /// 已证实父图的题名不参与距离竞争。
    fn certain(parent: usize, dir: Direction, gap: f64) -> Self {
        Self {
            parent,
            dir,
            gap,
            projection: 1.,
            coverage: 1.,
            offset: 0.,
        }
    }
    /// 先选物理距离，再看注释覆盖率、投影重叠率和中心偏移。
    fn rank(self) -> [f64; 4] {
        [self.gap, -self.coverage, -self.projection, self.offset]
    }
}
/// 读取分析阶段确认的非退化框。
fn original(v: &Assembled) -> Option<Box4> {
    geo::normalize(assembly::bounds(&v.value["bbox"]), false)
}
/// 把物理对象转换到指定文字的阅读方向。
fn local(v: &Assembled, size: Size, angle: i32) -> Option<Box4> {
    original(v).map(|b| geo::rotate(b, size, angle))
}
/// 缺少逐行字高时，以转正框高除以实际行数。
fn line_height(v: &Assembled, size: Size) -> f64 {
    v.em(local(v, size, v.direction()).map_or(1., |b| (depth(b) / v.count().max(1) as f64).max(1.)))
}
/// 图表关键词用于区分图形题名和紧邻的数值网格。
fn chart(p: &Assembled) -> bool {
    re!(r"(?i)\b(?:graph|chart|plot)\b").is_match(p.text())
}
mod candidates;
mod expand;
mod notes;
mod parents;
mod regions;
mod relations;
/// 通过题名标记、父块几何、原始行和栏位关系完成注释绑定，返回更新后的绝对块下标。
pub(crate) fn bind(blocks: &mut Vec<Assembled>, size: Size, merge: bool) -> Vec<Vec<usize>> {
    let mut kinds = candidates::collect(blocks);
    if kinds.is_empty() {
        return vec![];
    }
    let h = median(
        kinds
            .keys()
            .map(|&i| line_height(&blocks[i], size))
            .collect(),
    );
    let mut parents = parents::collect(blocks, size, h);
    if parents.is_empty() {
        return vec![];
    }
    parents::panels(blocks, size, &mut parents, &mut kinds);
    let mut assignments = kinds
        .iter()
        .filter_map(|(&i, &k)| {
            relations::choose(i, k, blocks, size, &parents, &kinds).map(|r| (i, r))
        })
        .collect::<Relations>();
    expand::confirmed_relations(blocks, size, &parents, &kinds, &mut assignments);
    expand::bilingual(blocks, size, &kinds, &mut assignments);
    expand::across(blocks, size, &parents, &mut kinds, &mut assignments);
    let consumed = if merge {
        notes::merge(blocks, size, &parents, &kinds, &assignments)
    } else {
        BTreeSet::new()
    };
    let has_grid = parents.iter().any(|v| v.numeric);
    for (&i, r) in &assignments {
        let p = &parents[r.parent];
        blocks[i].value["type"] = json!(match kinds[&i] {
            Caption => "caption",
            Footnote => "footnote",
        });
        blocks[i].value["_visual_annotation_direction"] = json!(r.dir);
        if kinds[&i] == Caption && p.ids.len() == 1 && !p.numeric && has_grid && chart(&blocks[i]) {
            blocks[i].value["_native_annotation_parent_bbox"] =
                blocks[p.ids[0]].value["bbox"].clone();
        }
    }
    let mut out = regions::build(blocks, size, &parents, &assignments);
    if !consumed.is_empty() {
        for i in out.iter_mut().flatten() {
            *i -= consumed.range(..*i).count()
        }
        let mut n = 0;
        blocks.retain(|_| {
            n += 1;
            !consumed.contains(&(n - 1))
        });
    }
    out
}

/// 统一形近的编号宽度和大小写，为双语题名和表题内嵌检查提供同一键。
pub(crate) fn label(text: &str) -> Option<String> {
    identifier(&normalized(text)).map(|(id, _)| id.nfkc().collect::<String>().to_lowercase())
}
