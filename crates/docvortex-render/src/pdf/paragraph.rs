//! 使用预先测量的字形序列排版。重测只更新换行位置，分页只引用相应区间。
use super::{
    Context, Diagnostics, Location,
    canvas::{ACCENT, Canvas, Color, MUTED, Pos},
    fonts::{Font, cannot_start},
    math::Vector,
    style::Style,
};
use docvortex_common::unicode::category;
use docvortex_schema::{BlockType, InlineSpan, InlineStyle, Result};
use std::{ops::Range, sync::Arc};

#[derive(Clone, Debug)]
struct Face {
    font: Font,
    size: f64,
    color: Color,
    rise: f64,
    underline: bool,
    strike: bool,
    link: Option<Arc<str>>,
    formula: Option<Vector>,
    formula_row: bool,
}
impl Face {
    /// 由段落和行内标记确定装饰线、上下标升降及颜色。
    fn new(style: Style, styles: &[InlineStyle], link: Option<&Arc<str>>) -> Self {
        use InlineStyle::*;
        let rise = if styles.contains(&Superscript) {
            style.size * 0.5
        } else if styles.contains(&Subscript) {
            -style.size * 0.5
        } else {
            0.
        };
        let size = if rise == 0. {
            style.size
        } else {
            style.size - (style.size * 0.2).min(2.)
        };
        Self {
            font: style.base,
            size,
            color: if link.is_some() { ACCENT } else { style.color },
            rise,
            underline: link.is_some() || styles.contains(&Underline) || styles.contains(&Emphasis),
            strike: styles.contains(&Strikethrough),
            link: link.cloned(),
            formula: None,
            formula_row: false,
        }
    }
    /// 只合并无独立矢量的相邻同型文本。
    fn matches(&self, other: &Self) -> bool {
        self.font == other.font
            && self.size == other.size
            && self.color == other.color
            && self.rise == other.rise
            && self.underline == other.underline
            && self.strike == other.strike
            && self.link == other.link
            && self.formula.is_none()
            && other.formula.is_none()
    }
}
#[derive(Clone, Copy, Debug)]
struct Unit {
    ch: char,
    face: u32,
    width: f64,
}
impl Unit {
    /// 西文普通空白可折叠，不间断空格保留。
    fn space(self) -> bool {
        !matches!(self.ch, '\n' | '\u{a0}') && self.ch.is_whitespace()
    }
}
#[derive(Debug)]
struct Line {
    range: Range<usize>,
    width: f64,
    indent: f64,
    height: f64,
    size: f64,
    ascent: f64,
    descent: f64,
    scaled: Option<(usize, f64)>,
}
#[derive(Debug)]
pub(super) struct Paragraph {
    pub style: Style,
    pub loc: Location,
    pub placeholder: bool,
    pub title: bool,
    pub height: f64,
    pub width: f64,
    anchor: Option<String>,
    faces: Vec<Face>,
    units: Vec<Unit>,
    lines: Vec<Line>,
    cjk: bool,
    auto: bool,
    simple: bool,
    top: f64,
}
/// 代码与公式降级文本以四列制表位展开，各行独立。
pub(super) fn expand_tabs(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut column = 0;
    for ch in source.chars() {
        if ch == '\t' {
            let n = 4 - column % 4;
            out.extend(std::iter::repeat_n(' ', n));
            column += n
        } else {
            out.push(ch);
            column = if matches!(ch, '\n' | '\r') {
                0
            } else {
                column + 1
            }
        }
    }
    out
}
/// 将 XML 无法表达的控制字符替换为可见缺字符。
pub(super) fn cleaned(c: char) -> char {
    if matches!(c,'\0'..='\x08'|'\x0b'|'\x0c'|'\x0e'..='\x1f'|'\u{fffe}'|'\u{ffff}') {
        '�'
    } else {
        c
    }
}
impl Paragraph {
    /// 记录源页和字形，延迟行拆分以支持表格列宽与标题排版复用。
    pub fn new(
        ctx: &mut Context<'_>,
        loc: Location,
        spans: &[InlineSpan],
        mut style: Style,
        anchor: Option<&str>,
        max_width: f64,
    ) -> Self {
        if ctx.original {
            style.background = None
        }
        let mut p = Self {
            style,
            loc,
            placeholder: false,
            title: false,
            height: 0.,
            width: -1.,
            top: 0.,
            anchor: ctx.attach(anchor),
            faces: Vec::new(),
            units: Vec::new(),
            lines: Vec::new(),
            cjk: false,
            auto: ctx.original && style.cell,
            simple: false,
        };
        p.append(ctx, spans, None, max_width);
        if p.units.is_empty() && p.anchor.is_none() {
            p.text("\u{200b}", style, &[], None)
        }
        p.cjk &= !matches!(loc.kind, BlockType::CodeBody | BlockType::AlgorithmBody);
        // 单字体、无内嵌对象的段落按样式固定行距。混排与换行回调使用逐行上下界。
        p.simple = p.faces.len() == 1
            && p.anchor.is_none()
            && spans.len() == 1
            && !p
                .units
                .iter()
                .any(|u| matches!(u.ch, '\n' | '\0' | '&' | '<' | '>'));
        p.auto &= !p.simple;
        p.auto |= p.cjk && p.faces.iter().any(|f| f.formula.is_some());
        if !p.cjk {
            p.collapse()
        }
        // 单个换行回调没有可见文本，原排版器将其测为零行；多个换行则保留显式空行。
        if p.anchor.is_none()
            && p.units.len() == 1
            && p.units[0].ch == '\n'
            && matches!(spans,[InlineSpan::Text{content,..}]if content=="\n")
        {
            p.units.clear()
        }
        p
    }
    /// 为重排占位框添加远程链接和独立小字号的源位置。
    pub fn append_location(&mut self, url: Option<&str>) {
        let style = Style {
            preserve: true,
            ..self.style
        };
        if let Some(url) = url {
            self.text("\n", style, &[], None);
            let first = self.faces.len();
            self.text(url, style, &[], Some(&url.into()));
            for face in &mut self.faces[first..] {
                face.underline = false
            }
        }
        self.text("\n", style, &[], None);
        self.text(
            &self.loc.to_string(),
            Style { size: 7., ..style },
            &[],
            None,
        );
        self.cjk = false;
        self.simple = false;
        self.collapse();
    }
    /// 在字形缓冲区内折叠西文空白，保留强制换行控制符。
    fn collapse(&mut self) {
        let mut blank = true;
        self.units.retain_mut(|u| {
            if u.space() {
                if blank {
                    return false;
                }
                u.ch = ' ';
                let f = &self.faces[u.face as usize];
                u.width = f.font.width(' ', f.size);
                blank = true;
            } else {
                blank = u.ch == '\n'
            }
            true
        });
    }
    /// 添加不可拆分的行内矢量，链接和原字号随每个片段一起保留。
    fn push_formula(&mut self, v: Vector, link: Option<&Arc<str>>, max_width: f64, own_line: bool) {
        let mut f = Face::new(self.style, &[], link);
        let width = if max_width > 0. {
            v.width.min(max_width)
        } else {
            v.width
        };
        f.formula = Some(v);
        f.formula_row = own_line;
        let face = self.faces.len() as u32;
        self.faces.push(f);
        self.units.push(Unit {
            ch: '\0',
            face,
            width,
        });
    }
    /// 将文本、代码、公式和链接转成共用的字形序列。
    fn append(
        &mut self,
        ctx: &mut Context<'_>,
        spans: &[InlineSpan],
        link: Option<&Arc<str>>,
        max_width: f64,
    ) {
        let style = self.style;
        for span in spans {
            match span {
                InlineSpan::Text { content, styles } => self.text(content, style, styles, link),
                InlineSpan::CodeInline { content } => self.text(
                    &expand_tabs(content),
                    Style {
                        base: Font::Mono,
                        size: ((style.size * 0.9).max(6.) * 1000.).round() / 1000.,
                        ..style
                    },
                    &[],
                    link,
                ),
                InlineSpan::EquationInline { content } => {
                    match ctx.formulas.get(content, true, style.size) {
                        Ok(v) => {
                            let width = max_width - style.indent - style.first.max(0.);
                            if self.loc.kind == BlockType::Text
                                && !style.cell
                                && let Some(rows) = v.wrap_additive(content, style.size, width)
                                && (!ctx.original
                                    || rows
                                        .iter()
                                        .map(|v| v.height.max(style.leading))
                                        .sum::<f64>()
                                        + 2. * style.leading
                                        <= ctx.available[1])
                            {
                                for row in rows {
                                    self.push_formula(row, link, width, true);
                                }
                                self.auto = true;
                            } else {
                                self.push_formula(v, link, max_width, false);
                            }
                        }
                        Err(e) => {
                            self.loc.report(
                                &mut ctx.diagnostics,
                                "pdf_formula_fallback",
                                format_args!("PDF inline formula fallback: {e}"),
                            );
                            self.text(
                                &format!("\u{24}{}\u{24}", expand_tabs(content)),
                                Style {
                                    base: Font::Mono,
                                    color: MUTED,
                                    ..style
                                },
                                &[],
                                link,
                            );
                        }
                    }
                }
                InlineSpan::Hyperlink { url, content } => {
                    let target = ctx.link(url).map(Arc::from);
                    self.append(ctx, content, target.as_ref(), max_width);
                    if target.is_none() && url.starts_with('#') {
                        self.loc.report(
                            &mut ctx.diagnostics,
                            "pdf_unmatched_link",
                            format_args!("Unmatched PDF internal link: {url}"),
                        )
                    }
                }
            }
        }
    }
    /// 按字符选择实际字体，同时保存原字形宽度用于缩放试排。
    fn text(&mut self, s: &str, style: Style, styles: &[InlineStyle], link: Option<&Arc<str>>) {
        let bold = styles.contains(&InlineStyle::Bold);
        let italic = styles.contains(&InlineStyle::Italic);
        let mut face = Face::new(style, styles, link);
        let mut prev = None;
        for mut c in s.chars().map(cleaned) {
            if c == '\n' && !style.preserve {
                c = ' '
            }
            let font = Font::select(c, style.base, bold, italic);
            if prev != Some(font) {
                prev = Some(font);
                self.cjk |= font.cjk();
                face.font = font;
                if self.faces.last().is_none_or(|f| !f.matches(&face)) {
                    self.faces.push(face.clone())
                }
            }
            let width = if c == '\n' {
                0.
            } else {
                font.width(c, face.size)
            };
            self.units.push(Unit {
                ch: c,
                face: (self.faces.len() - 1) as u32,
                width,
            });
        }
    }
    /// 判断段落是否可以作为同页标题的字号参考。
    pub fn visible(&self) -> bool {
        !self.placeholder
            && self
                .units
                .iter()
                .any(|u| !matches!(u.ch, ' ' | '\n' | '\t' | '\r' | '\u{200b}'))
    }
    /// 可读性检查包含上下标与嵌入代码的局部字号。
    pub fn minimum_size(&self) -> f64 {
        self.faces
            .iter()
            .map(|f| f.size)
            .fold(self.style.size, f64::min)
    }
    /// 返回最小不可拆分宽度与自然行宽，用于分配列宽。
    pub fn widths(&self) -> (f64, f64) {
        if !self.cjk
            && self.faces.len() == 1
            && self.faces[0].formula.is_none()
            && !self.units.iter().any(|u| u.ch == '\n')
        {
            // 单一西文字体按整个单词的千分之一 em 总和转点，避免列宽恰好容下一串数字时的累计误差。
            let face = &self.faces[0];
            let mut min = 0_f64;
            let mut width = 0.;
            for part in self.units.split(|u| u.space()).filter(|s| !s.is_empty()) {
                let w =
                    part.iter().map(|u| face.font.advance(u.ch)).sum::<f64>() * 0.001 * face.size;
                if width > 0. {
                    width += face.font.width(' ', face.size)
                }
                width += w;
                min = min.max(w);
            }
            return (min, width);
        }
        let (mut current, mut longest, mut word, mut minimum) = (0f64, 0f64, 0f64, 0f64);
        for u in &self.units {
            if self.cjk || u.space() || u.ch == '\n' || u.ch == '\0' {
                // 西文公式片段可独立换行，按自然宽度计算首选列宽，不挤压整张表的字号。
                let min_unit = if u.ch == '\0' && !self.cjk {
                    0.
                } else {
                    u.width
                };
                minimum = minimum.max(word).max(min_unit);
                word = 0.
            } else {
                word += u.width
            }
            if u.ch == '\n' {
                longest = longest.max(current);
                current = 0.
            } else {
                current += u.width
            }
        }
        (minimum.max(word), longest.max(current))
    }
    /// 单一西文单元格以完整词宽精确判定能否放下，再按字符累计断词。
    fn exceeds_cell(&self, range: Range<usize>, width: f64) -> bool {
        if !self.style.cell || !self.simple || self.cjk {
            return false;
        }
        let face = &self.faces[0];
        let total = self.units[range]
            .iter()
            .map(|u| face.font.advance(u.ch))
            .sum::<f64>();
        total * 0.001 * face.size > width
    }
    /// 寻找行尾。中日韩采用行首禁则与悬挂标点，西文优先在词间断行。
    fn break_line(&self, start: usize, width: f64) -> (usize, usize, Option<(usize, f64)>) {
        let mut used = 0.;
        let mut split = None;
        let mut shrink = 0.;
        let mut after_formula = None;
        let mut scale = None;
        for (i, &u) in self.units.iter().enumerate().skip(start) {
            if u.ch == '\n' {
                return (i, i + 1, scale);
            }
            // 分行公式的末行也独占一行，防止紧随的链接被切成两条。已有的显式换行只消费一次。
            if u.ch == '\0' && self.faces[u.face as usize].formula_row {
                if i > start {
                    return (i, i, scale);
                }
                let end = i + 1;
                let next = end + usize::from(self.units.get(end).is_some_and(|v| v.ch == '\n'));
                let fit = (width > 0. && u.width > width).then(|| (i, width / u.width));
                return (end, next, fit);
            }
            if self.cjk && used == 0. && u.ch == '\0' && u.width > width && width > 0. {
                scale = Some((i, width / u.width));
                used = width
            } else {
                used += u.width
            }
            if !self.cjk && u.space() {
                shrink += u.width * 0.05;
                split = Some(i)
            }
            if used <= width + shrink + 1e-6 || used <= 0. {
                if u.ch == '\0' && !self.cjk {
                    after_formula = Some(i + 1);
                }
                if used <= width || split.is_some() || !self.exceeds_cell(start..i + 1, width) {
                    continue;
                }
            }
            if self.cjk {
                let mut last = i;
                if u.ch != '\0' && u.ch < '\u{3000}' {
                    let limit = (start + i).div_ceil(2);
                    if let Some(j) = (limit + 1..i).rev().find(|&j| {
                        let ch = self.units[j].ch;
                        ch >= '\u{3000}' || category(ch) == "Zs"
                    }) {
                        last = j + 1
                    }
                }
                let end = last + usize::from(last == start || cannot_start(self.units[last].ch));
                return (end, end, scale);
            }
            // 公式是独立片段。链接等紧随其后的文本可整体移到下一行。
            if let Some(end) = after_formula
                && split.is_none_or(|j| j < end)
            {
                return (end, end, scale);
            }
            if let Some(space) = split
                && space > start
            {
                // 超过整行宽度的长单词直接利用本行余宽，尤其是超链接与连续代码。
                let mut word = 0.;
                for unit in &self.units[space + 1..] {
                    if unit.space() || unit.ch == '\n' {
                        break;
                    }
                    word += unit.width;
                    if word > self.width - self.style.indent + 1e-6 && i > space + 1 {
                        // 拆分长单词按未压缩的字符宽度处理，空格收缩只用于整词试排。
                        let mut end = i;
                        while end > space + 1 && used - u.width > width + 1e-6 {
                            end -= 1;
                            used -= self.units[end].width;
                        }
                        return (end, end, scale);
                    }
                }
                return (space, space + 1, scale);
            }
            let end = i.max(start + 1);
            return (end, end, scale);
        }
        (self.units.len(), self.units.len(), scale)
    }
    /// 汇总上升、下降与矢量高度，标题要包含上下标的全部墨迹。
    fn line(&self, range: Range<usize>, indent: f64, scaled: Option<(usize, f64)>) -> Line {
        let mut width = 0f64;
        let (mut size, mut ascent, mut descent) = (0f64, 0f64, 0f64);
        for i in range.clone() {
            let u = self.units[i];
            let f = &self.faces[u.face as usize];
            let w = u.width * scaled.filter(|v| v.0 == i).map_or(1., |v| v.1);
            width += w;
            size = size.max(f.size);
            // 原版富文本标题在自动折行时，独占续行的图片片段沿用上一行的字体度量。
            // 公式矢量保留原有墨迹尺寸，不再重复增加上下留白。
            let (a, d) = if self.title
                && !self.cjk
                && f.formula.is_some()
                && range.len() == 1
                && i > 0
                && self.units[i - 1].ch != '\n'
            {
                let previous = &self.faces[self.units[i - 1].face as usize];
                previous.font.bounds(previous.size)
            } else if let Some(v) = &f.formula {
                (
                    (v.height - v.descent) * w / v.width,
                    -v.descent * w / v.width,
                )
            } else {
                f.font.bounds(f.size)
            };
            ascent = ascent.max(a);
            descent = descent.min(d);
            if self.title {
                ascent = ascent.max(a + f.rise);
                descent = descent.min(d + f.rise)
            }
        }
        // 单样式西文在长词强制断开前，连首字母都放不下时会留下空的首段。
        // 该段不输出字符，但前导空格仍参与行宽和词距收缩。按字符累计到超限即停止。
        if self.simple
            && !self.cjk
            && let Some(gap) = self.units.get(range.end).filter(|u| u.space())
            && let Some(first) = self.units.get(range.end + 1)
            && width + indent + gap.width + first.width > self.width + 1e-6
            && first.width <= self.width - self.style.indent
        {
            let mut word_width = 0.;
            for u in &self.units[range.end + 1..] {
                if u.space() || u.ch == '\n' {
                    break;
                }
                word_width += u.width;
                if word_width > self.width - indent + 1e-6 {
                    width += gap.width;
                    break;
                }
            }
        }
        if range.is_empty()
            || range.end < self.units.len() && self.units[range.end].ch == '\n'
            || self.anchor.is_some() && range.start == 0
        {
            size = size.max(self.style.size);
            let (a, d) = self.style.base.bounds(self.style.size);
            ascent = ascent.max(a);
            descent = descent.min(d)
        }
        let mut height = self.style.leading;
        if self.title || self.auto {
            height = height.max(ascent - descent)
        }
        Line {
            range,
            width,
            indent,
            scaled,
            size,
            ascent,
            descent,
            height,
        }
    }
    /// 以可用宽度建立行索引，支持原版逐档试排。
    pub fn wrap(&mut self, width: f64) -> f64 {
        if self.width == width {
            return self.height;
        }
        self.width = width;
        self.lines.clear();
        self.top = 0.;
        let mut start = 0;
        while start < self.units.len() {
            let indent = self.style.indent
                + if self.lines.is_empty() {
                    self.style.first
                } else {
                    0.
                };
            let (mut end, next, scaled) = self.break_line(start, width - indent);
            if !self.cjk {
                while end > start && self.units[end - 1].space() {
                    end -= 1
                }
            }
            let mut line = self.line(start..end, indent, scaled);
            if self.style.center {
                line.indent += (width - indent - line.width) * 0.5
            }
            self.lines.push(line);
            // 填满整行的行内矢量在基线中强制单独断行，后续空格留给文本片段。
            // 正常词间断行（包括前一词为公式）则消费分隔空白，避免续行缩进。
            let full_formula = end == start + 1
                && self.units[start].ch == '\0'
                && self.units[start].width >= width - indent;
            start = next;
            if !self.cjk && full_formula && next == end + 1 && self.units[end].space() {
                start = end;
            } else if !self.cjk {
                while start < self.units.len() && self.units[start].space() {
                    start += 1
                }
            }
        }
        self.height = self.lines.iter().map(|l| l.height).sum();
        if self.title
            && let Some(first) = self.lines.first()
        {
            let mut baseline = first.size;
            let mut bottom = 0f64;
            for (i, line) in self.lines.iter().enumerate() {
                if i > 0 {
                    baseline += self.advance(i)
                }
                self.top = self.top.max(line.ascent - baseline);
                bottom = bottom.max(baseline - line.descent)
            }
            self.height = self.height.max(bottom) + self.top;
        }
        self.height
    }
    /// 自动行距取上一行的下降与本行上升之和，保留样式最小距离。
    fn advance(&self, i: usize) -> f64 {
        let h = self.style.leading;
        if self.auto || self.title {
            (h / 6.).max(-self.lines[i - 1].descent) + (h * 5. / 6.).max(self.lines[i].ascent)
        } else {
            h
        }
    }
    /// 页切分不改变总行数。
    pub fn count(&self) -> usize {
        self.lines.len()
    }
    /// 预格式化文本在硬换行处分页时，原段落引擎把换行标记交给续页再测量一次。
    fn continuation_leading(&self, start: usize) -> f64 {
        if start > 0
            && self.style.preserve
            && !self.cjk
            && self
                .units
                .get(self.lines[start - 1].range.end)
                .is_some_and(|v| v.ch == '\n')
        {
            self.style.leading
        } else {
            0.
        }
    }
    /// 累加指定区间高度，完整绘制时包含标题上下安全边界。
    pub fn range_height(&self, range: Range<usize>) -> f64 {
        if range.start == 0 && range.end == self.lines.len() {
            self.height
        } else {
            self.continuation_leading(range.start)
                + self.lines[range].iter().map(|l| l.height).sum::<f64>()
        }
    }
    /// 选择能放进剩余区域的完整行，正文保留首尾至少两行。
    pub fn fit_lines(&self, start: usize, available: f64) -> usize {
        let mut left = available - self.continuation_leading(start);
        for i in start..self.lines.len() {
            left -= self.lines[i].height;
            if left < -1e-6 {
                let mut end = i;
                if !self.style.cell {
                    if self.lines.len() - end == 1 {
                        end = end.saturating_sub(1)
                    }
                    if end < start + 2 {
                        return start;
                    }
                }
                return end;
            }
        }
        self.count()
    }
    /// 绘制本页的连续行，跨页后不重新测量剩余正文。
    pub fn draw(
        &self,
        canvas: &mut Canvas,
        at: Pos,
        range: Range<usize>,
        logs: &mut Diagnostics,
    ) -> Result<()> {
        if let Some((color, pad)) = self.style.background {
            // 分页切段时最后一个硬换行由下页重新测量，空行本身不在本页绘制背景。
            let mut height = self.range_height(range.clone());
            if range.end < self.lines.len()
                && range.end > range.start
                && self.lines[range.end - 1].range.is_empty()
                && self.continuation_leading(range.end) > 0.
            {
                height -= self.style.leading;
            }
            canvas.paragraph_box(at, self.width, height, color, pad);
        }
        let Some(first) = self.lines.get(range.start) else {
            return Ok(());
        };
        let mut y = first.size + self.top + self.continuation_leading(range.start);
        if range.start == 0
            && let Some(key) = &self.anchor
        {
            let h = self.style.leading;
            let leading = if self.auto || self.title {
                (h / 6.).max(-first.descent) + (h * 5. / 6.).max(first.ascent)
            } else {
                h
            };
            canvas.anchor(key, at.offset(first.indent, y - leading))
        }
        for idx in range.clone() {
            if idx > range.start {
                y += self.advance(idx)
            }
            let line = &self.lines[idx];
            if let Some((i, scale)) = line.scaled
                && self.faces[self.units[i].face as usize].size * scale < 6.
            {
                self.loc.report(
                    logs,
                    "pdf_layout_small_text",
                    "Inline formula fitted below 6 pt",
                )
            }
            self.draw_line(canvas, at.offset(0., y), line)?;
        }
        Ok(())
    }
    /// 相邻同型字形共用文字指令，链接在一行内跨字体合并。
    fn draw_line(&self, canvas: &mut Canvas, at: Pos, line: &Line) -> Result<()> {
        let mut i = line.range.start;
        let mut x = line.indent;
        let mut spacing = 0.;
        if line.width + x > self.width + 1e-8 {
            let n = self.units[line.range.clone()]
                .iter()
                .filter(|u| u.ch == '\u{a0}' || !self.cjk && u.space())
                .count();
            if n > 0 {
                spacing = (self.width - x - line.width) / n as f64;
                canvas.word_spacing(spacing * at.scale)
            }
        }
        let mut label = String::new();
        let mut link_start = x;
        let mut link_low = f64::INFINITY;
        let mut link_high = f64::NEG_INFINITY;
        while i < line.range.end {
            let u = self.units[i];
            let f = &self.faces[u.face as usize];
            let origin = at.offset(x, -f.rise);
            let start = x;
            let first = i;
            if let Some(vector) = &f.formula {
                let mut w = u.width * line.scaled.filter(|r| r.0 == i).map_or(1., |r| r.1);
                // 保留自然行高和相邻列的正文字号，超宽单行矢量仅在实际绘制时等比缩入本格。
                if self.style.cell && line.range.len() == 1 && self.width > x {
                    w = w.min(self.width - x);
                }
                let scale = w / vector.width;
                vector.draw(
                    canvas,
                    origin
                        .offset(0., (vector.descent - vector.height) * scale)
                        .scaled(scale),
                );
                i += 1;
                x += w;
            } else {
                label.clear();
                while i < line.range.end && self.units[i].face == u.face {
                    label.push(self.units[i].ch);
                    x += self.units[i].width;
                    if matches!(self.units[i].ch, ' ' | '\u{a0}') {
                        x += spacing
                    }
                    i += 1;
                }
                canvas.text(origin, &label, f.font, f.size, f.color)?;
            }
            // 链接内换字体仍属同一热区。只在转到另一目标或正文时扣掉片段尾部空白，
            // 不移动后续字形，也不裁去不换行空格或行尾本身的范围。
            let leaves_link = f.link.is_some()
                && i < line.range.end
                && self.faces[self.units[i].face as usize].link != f.link;
            let end = if leaves_link {
                let trailing = self.units[first..i]
                    .iter()
                    .rev()
                    .take_while(|u| u.space() || u.ch == '\u{200b}')
                    .map(|u| u.width)
                    .sum::<f64>();
                (x - trailing).max(start)
            } else {
                x
            };
            if f.underline {
                canvas.line(
                    origin.offset(0., f.size * 0.125),
                    end - start,
                    0.,
                    f.size / 15.,
                    f.color,
                )
            }
            if f.strike {
                canvas.line(
                    origin.offset(0., -f.size * 0.25),
                    x - start,
                    0.,
                    f.size / 15.,
                    f.color,
                )
            }
            if let Some(link) = &f.link {
                // 单个格式片段按整行生成点击范围，多片段链接覆盖所有上下标。
                if self.simple {
                    link_low = -f.size / 8.;
                    link_high = link_low + self.style.leading;
                } else {
                    link_low = link_low.min(f.rise - f.size * 0.2);
                    link_high = link_high.max(f.rise + f.size);
                }
                if i == line.range.end || leaves_link {
                    canvas.link(
                        link,
                        at.offset(link_start, -link_high),
                        end - link_start,
                        link_high - link_low,
                    );
                    link_start = x;
                    link_low = f64::INFINITY;
                    link_high = f64::NEG_INFINITY;
                }
            } else {
                link_start = x
            }
        }
        if spacing != 0. {
            canvas.word_spacing(0.)
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
