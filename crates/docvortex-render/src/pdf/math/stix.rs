//! STIX Two Math 原生排版。以 OpenType MATH 的实际度量定位轮廓，
//! 字号、运算符字典与间距遵循基线 ZiaMath（MIT，见 licenses/ziamath.txt）。
//! 输入是已通过语法检查的 MathML。没有对应排版器的结构整体回到通用矢量引擎。
use super::Vector;
use roxmltree::Node;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};
use ttf_parser::{
    Face, GlyphId,
    math::{Constants, MathValue, Table},
};
mod paint;
mod scripts;
mod structures;
mod token;
type El<'a> = Node<'a, 'a>;
type Params = HashMap<String, String>;
#[derive(Deserialize)]
struct Dictionary {
    operators: HashMap<String, HashMap<String, Params>>,
    leftfences: HashSet<String>,
    integrals: HashSet<String>,
    script: HashMap<u16, u16>,
    min_size: f64,
    italic: HashMap<char, char>,
    variants: HashMap<String, HashMap<char, char>>,
}
static DATA: LazyLock<Dictionary> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../../resources/pdf/math.json"))
        .expect("STIX dictionary")
});
static FONT: LazyLock<Face<'static>> = LazyLock::new(|| {
    Face::parse(
        include_bytes!("../../../../../resources/pdf/STIXTwoMath-Regular.ttf"),
        0,
    )
    .expect("STIX Two Math")
});
static MATH: LazyLock<Table<'static>> = LazyLock::new(|| FONT.tables().math.expect("MATH table"));
static C: LazyLock<Constants<'static>> = LazyLock::new(|| MATH.constants.expect("MATH constants"));

/// 取字体单位下的 OpenType 参数。
fn value(record: MathValue<'_>) -> f64 {
    f64::from(record.value)
}
/// 统一获取节点的本地标签名，避免前缀影响分派。
fn tag<'a>(node: El<'a>) -> &'a str {
    node.tag_name().name()
}
/// MathML 行与普通分组共享行内布局规则。
fn is_row(name: &str) -> bool {
    matches!(name, "math" | "mrow" | "mstyle" | "mtd" | "msqrt")
}
/// 仅枚举元素，跳过缩进和注释。
fn children(node: El<'_>) -> impl Iterator<Item = El<'_>> {
    node.children().filter(Node::is_element)
}

#[derive(Clone, Copy, Default)]
struct Style<'a> {
    size: f64,
    level: u16,
    display: bool,
    block: bool,
    script: bool,
    frac: bool,
    variant: &'a str,
    natural: bool,
    stretch: Option<(f64, f64)>,
    width: Option<f64>,
    multiline: bool,
}
impl<'a> Style<'a> {
    /// 依次继承显式样式和结构推导的层级。
    fn inherit(mut self, node: El<'a>) -> Self {
        if let Some(d) = node.attribute("displaystyle") {
            self.display = d == "true"
        }
        if let Some(v) = node.attribute("mathvariant") {
            self.variant = v
        }
        if let Some(n) = node.attribute("scriptlevel").and_then(|x| x.parse().ok()) {
            self.level = n
        }
        self
    }
    /// 按字体推荐的脚本比例缩放，限制嵌套公式最小字号。
    fn points(self) -> f64 {
        (self.size * (f64::from(C.script_percent_scale_down()) / 100.).powi(self.level.into()))
            .max(DATA.min_size)
    }
    /// 返回一个字体设计单位对应的点数。
    fn scale(self) -> f64 {
        self.points() / f64::from(FONT.units_per_em())
    }
    /// 将 OpenType 常量转换至当前字号。
    fn pt(self, m: MathValue<'_>) -> f64 {
        value(m) * self.scale()
    }
    /// 计算标准数学空白宽度，参数按十八分之一 em 表示。
    fn space(self, n: f64) -> f64 {
        n / 18. * 10.00002 * 1.333 * (self.points() / 10.)
    }
    /// 只接受已知数学长度和有限十进制数，避免来自标记的无界占位。
    fn length(self, text: &str) -> f64 {
        let name = text.strip_prefix("negative").unwrap_or(text);
        let n = match name {
            "veryverythinmathspace" => 1,
            "verythinmathspace" => 2,
            "thinmathspace" => 3,
            "mediummathspace" => 4,
            "thickmathspace" => 5,
            "verythickmathspace" => 6,
            "veryverythickmathspace" => 7,
            _ => 0,
        };
        if n > 0 {
            return self.space(if name == text {
                f64::from(n)
            } else {
                -f64::from(n)
            });
        }
        let i = text
            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .len();
        let Ok(x) = text[..i].parse::<f64>() else {
            return 0.;
        };
        if !x.is_finite() || x.abs() > 1e5 {
            return 0.;
        }
        let unit = match &text[i..] {
            "" | "px" => return x,
            "pt" => 1.,
            "ex" => 4.30554 * self.points() / 10.,
            "em" => 10.00002 * self.points() / 10.,
            "mu" => 0.5555 * self.points() / 10.,
            "cm" => 28.45274,
            "mm" => 2.84526,
            "in" => 72.27,
            "pc" => 12.,
            "dd" => 1.07,
            "bp" => 1.00374,
            _ => 0.,
        };
        x * unit * 1.333
    }
}
#[derive(Clone, Copy)]
enum Ink {
    Glyph(GlyphId, f64),
    Bar(f64, f64),
}
#[derive(Clone, Copy)]
struct Mark {
    x: f64,
    y: f64,
    ink: Ink,
}
#[derive(Default)]
struct Area {
    left: f64,
    right: f64,
    low: f64,
    high: f64,
    advance: f64,
    marks: Vec<Mark>,
    movable: bool,
    after: f64,
    integral: bool,
    accent: Option<f64>,
    base_glyph: Option<GlyphId>,
}
impl Area {
    /// 建立以基线为原点、度量朝上的区域，推进量默认为最右边界。
    fn new(left: f64, right: f64, low: f64, high: f64) -> Self {
        Self {
            left,
            right,
            low,
            high,
            advance: right,
            ..Default::default()
        }
    }
    /// 添加子式，位置采用页面坐标，向右和向下为正。
    fn place(&mut self, child: Self, x: f64, y: f64) {
        self.base_glyph = child.base_glyph;
        self.marks.extend(child.marks.into_iter().map(|m| Mark {
            x: m.x + x,
            y: m.y + y,
            ink: m.ink,
        }));
    }
    /// 写入分数线、上划线和根号顶线。
    fn bar(&mut self, x: f64, y: f64, w: f64, h: f64) {
        if w > 0. && h > 0. {
            self.base_glyph = None;
            self.marks.push(Mark {
                x,
                y,
                ink: Ink::Bar(w, h),
            })
        }
    }
    /// 返回首字形，供 OpenType 脚本间距计算。
    fn first(&self) -> Option<GlyphId> {
        if let Ink::Glyph(id, _) = self.marks.first()?.ink {
            Some(id)
        } else {
            None
        }
    }
    /// 返回尾字形，横线本身不能用于字形调整。
    fn last(&self) -> Option<GlyphId> {
        if let Some(id) = self.base_glyph {
            return Some(id);
        }
        if let Ink::Glyph(id, _) = self.marks.last()?.ink {
            Some(id)
        } else {
            None
        }
    }
    /// 求当前排版区域的水平跨度。
    fn width(&self) -> f64 {
        self.right - self.left
    }
    /// 同时遍历同一行的元素，先测定自然高度，再只重排可伸缩的运算符。
    fn row_parts(node: El<'_>, style: Style<'_>) -> Option<Vec<Self>> {
        let mut parts = vec![];
        let mut low = f64::INFINITY;
        let mut high = f64::NEG_INFINITY;
        let child_style = Style {
            stretch: None,
            ..style
        };
        // 预排时忽略伸缩部件自身的高度。测量模式向下传递，不再递归启动第二次预排。
        if !style.natural
            && children(node)
                .any(|n| matches!(tag(n), "mo" | "msubsup" | "msup" | "msub" | "munderover"))
        {
            for el in children(node) {
                let item = layout(
                    el,
                    Style {
                        natural: true,
                        ..child_style
                    },
                )?;
                low = low.min(item.low);
                high = high.max(item.high);
            }
        }
        for el in children(node) {
            let item = layout(
                el,
                Style {
                    stretch: (low <= high).then_some((low, high)),
                    ..child_style
                },
            )?;
            parts.push(item);
        }
        Some(parts)
    }
    /// 同一行的推进量和最右侧墨迹分别计算，换行后仍然使用每个完整子式的原始位置。
    fn append(&mut self, child: Self) {
        let x = self.advance;
        self.left = self.left.min(x + child.left);
        self.right = self.right.max(x + child.right);
        self.low = self.low.min(child.low);
        self.high = self.high.max(child.high);
        self.advance += child.advance;
        self.integral = child.integral;
        self.place(child, x, 0.);
    }
    /// 合并测得的数学节点。空组保持零尺寸。
    fn row(node: El<'_>, style: Style<'_>) -> Option<Self> {
        let parts = Self::row_parts(node, style)?;
        if parts.is_empty() {
            return Some(Self::default());
        }
        let mut row = Self::new(f64::INFINITY, 0., f64::INFINITY, f64::NEG_INFINITY);
        for child in parts {
            row.append(child);
        }
        Some(row)
    }
}

/// 只对通用数学节点执行原生排版，未处理的颜色、字体和扩展结构交给通用矢量后端。
fn layout(node: El<'_>, style: Style<'_>) -> Option<Area> {
    if node.has_attribute("mathcolor") || node.has_attribute("mathbackground") {
        return None;
    }
    let style = style.inherit(node);
    match tag(node) {
        "math" | "mrow" | "mstyle" | "mtd" => Area::row(node, style),
        "mi" | "mo" | "mn" | "mtext" => token::run(node, style),
        "mspace" if !node.has_attribute("linebreak") => Some(Area::new(
            0.,
            // 转换器用零宽加负起始边距表示反向间隔，例如 TeX 的反斜杠叹号。
            style.length(node.attribute("width")?)
                + node
                    .attribute("style")
                    .and_then(|v| v.strip_prefix("margin-inline-start:"))
                    .map_or(0., |v| style.length(v)),
            0.,
            0.,
        )),
        "msubsup" | "msup" | "msub" => scripts::apply(node, style),
        // 分式和组内的大算子按脚本试排；显式指定的上下限仍由独立的上下层布局处理。
        "munderover" | "mover" | "munder"
            if node.first_element_child()?.attribute("movablelimits") == Some("true")
                && (!style.display
                    || node
                        .ancestors()
                        .skip(1)
                        .any(|a| matches!(tag(a), "mrow" | "mfrac"))) =>
        {
            scripts::apply(node, style)
        }
        "mfrac" => structures::fraction(node, style),
        "msqrt" | "mroot" => structures::root(node, style),
        "munder" | "mover" | "munderover" => structures::limits(node, style),
        "mtable" => structures::table(node, style),
        _ => None,
    }
}
/// 舍入到基线 SVG 规定的千分之一点。
fn rounded(x: f64) -> f64 {
    (x * 1000.).round_ties_even() / 1000.
}
/// 普通排版和窄栏换行共用同一份复杂度限制。
fn document(xml: &str) -> Option<roxmltree::Document<'_>> {
    let doc = roxmltree::Document::parse(xml).ok()?;
    if doc.descendants().count() > 20000
        || doc
            .descendants()
            .any(|n| n.ancestors().take(80).count() >= 80)
    {
        return None;
    }
    Some(doc)
}
/// 仅沿唯一的数学根进入外层表，内层矩阵不参与分段。
fn outer_rows<'a>(doc: &'a roxmltree::Document<'_>) -> Option<Vec<El<'a>>> {
    let mut table = doc.root_element();
    while matches!(tag(table), "math" | "mrow") {
        let mut elements = children(table);
        table = elements.next()?;
        if elements.next().is_some() {
            return None;
        }
    }
    if tag(table) != "mtable" {
        return None;
    }
    let rows: Vec<_> = children(table).collect();
    if rows.is_empty() || rows.iter().any(|&row| tag(row) != "mtr") {
        return None;
    }
    Some(rows)
}
/// gather 的行间距由数学字体决定。首行基线为原点，行列式和矩阵仍在各自的单元格内排版。
pub(super) fn gathered_lines(xml: &str, size: f64) -> Option<Vector> {
    let doc = document(xml)?;
    let rows = outer_rows(&doc)?;
    let style = Style {
        size,
        display: true,
        block: true,
        ..Default::default()
    };
    let mut area = Area::default();
    let leading = 2. * style.pt(C.math_leading());
    for (i, row) in rows.into_iter().enumerate() {
        let mut cells = children(row);
        let cell = cells.next()?;
        if tag(cell) != "mtd" || cells.next().is_some() {
            return None;
        }
        let line = layout(cell, style)?;
        let y = if i == 0 {
            area.left = line.left;
            area.high = line.high;
            0.
        } else {
            line.high - area.low + leading
        };
        area.left = area.left.min(line.left);
        area.right = area.right.max(line.right);
        area.low = line.low - y;
        area.place(line, 0., y);
    }
    vector(area, size, true)
}
/// 按完整的直接行切分，保留原有列属性、嵌套结构与编号。
pub(super) fn display_parts(xml: &str, pages: usize) -> Option<Vec<String>> {
    if pages < 2 {
        return None;
    }
    let doc = document(xml)?;
    let rows = outer_rows(&doc)?;
    if rows.len() < 2 {
        return None;
    }
    let prefix = &xml[..rows.first()?.range().start];
    let suffix = &xml[rows.last()?.range().end..];
    rows.chunks(rows.len().div_ceil(pages))
        .map(|chunk| {
            let body = &xml[chunk.first()?.range().start..chunk.last()?.range().end];
            Some([prefix, body, suffix].concat())
        })
        .collect()
}
/// 把已检查的 MathML 一次排版为可重用的 PDF 命令序列。
pub(super) fn typeset(xml: &str, inline: bool, size: f64, multiline: bool) -> Option<Vector> {
    let doc = document(xml)?;
    let style = Style {
        size,
        display: !inline,
        block: !inline,
        multiline,
        ..Default::default()
    };
    vector(layout(doc.root_element(), style)?, size, multiline)
}
/// 用同一套字体度量和路径写出单行或分行后的每个片段。
fn vector(area: Area, size: f64, multiline: bool) -> Option<Vector> {
    let width = rounded(area.width());
    let height = rounded(area.high - area.low);
    if !(0.001..1e7).contains(&width) || !(0.001..1e7).contains(&height) {
        return None;
    }
    let commands = paint::draw(&area)?.into();
    Some(Vector {
        width,
        height,
        commands,
        axis: size * value(C.axis_height()) / f64::from(FONT.units_per_em()),
        descent: (height - rounded(area.high).max(0.)).max(0.),
        multiline,
    })
}

/// 只在已解析的顶层加减运算符前换行，运算符与右操作数始终相连。
/// 括号、复杂关系或超过栏宽的单项沿用原有整式缩放，绝不拆开上下标或分子分母。
pub(super) fn additive_lines(xml: &str, size: f64, width: f64) -> Option<Vec<Vector>> {
    let doc = document(xml)?;
    let mut root = doc.root_element();
    let mut style = Style {
        size,
        ..Default::default()
    };
    loop {
        if !matches!(tag(root), "math" | "mrow" | "mstyle")
            || root.has_attribute("mathcolor")
            || root.has_attribute("mathbackground")
        {
            return None;
        }
        style = style.inherit(root);
        let first = root.first_element_child()?;
        if first.next_sibling_element().is_some() {
            break;
        }
        root = first;
    }
    let terms = children(root).enumerate();
    for (i, n) in terms {
        if i % 2 == 0 {
            if !matches!(
                tag(n),
                "mi" | "mn" | "msub" | "msup" | "msubsup" | "mfrac" | "msqrt"
            ) {
                return None;
            }
        } else if tag(n) != "mo"
            || !matches!(n.text(), Some("+" | "-" | "−"))
            || n.attribute("form").is_some_and(|f| f != "infix")
        {
            return None;
        }
    }
    let mut parts = Area::row_parts(root, style)?.into_iter();
    let mut row = parts.next()?;
    let mut out = Vec::new();
    while let Some(mut op) = parts.next() {
        op.append(parts.next()?);
        let span = row.right.max(row.advance + op.right) - row.left.min(row.advance + op.left);
        if span > width {
            out.push(vector(row, size, false)?);
            row = op;
        } else {
            row.append(op);
        }
    }
    out.push(vector(row, size, false)?);
    (out.len() > 1 && out.iter().all(|v| v.width <= width)).then_some(out)
}
