//! 把语义块转换为排版单元，两种版式共享源位置、链接、公式和图像降级路径。
use super::{
    Context, Location,
    canvas::MM,
    flow::{Flow, Kind},
    math::Display,
    paragraph::{Paragraph, expand_tabs},
    spatial::Spatial,
    style::*,
    table::Template,
};
use crate::{
    RenderFormat,
    fragments::{parse_list_item_marker, reference_list_needs_bullets, strip_index_page_tail},
    raster::{self, Prepared},
};
use docvortex_common::{
    content::tex::split_formula_tag,
    markup::{Markup, ROOT},
    unicode::is_space,
};
use docvortex_schema::{
    Block, BlockType, FileSuffix, InlineSpan, PAGE_AUXILIARY_BLOCK_TYPES, inline_text,
};
use regex::Regex;
use std::sync::LazyLock;
static TABLE_TAG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<table\b").unwrap());
static TAG_TEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[\w .,:+/\-]+$").unwrap());

/// 仅在包含已知可见标签时做树形文本投影，保留纯文本的换行和尖括号。
fn plain_html(source: &str) -> String {
    static BLANK: LazyLock<Regex> = LazyLock::new(|| Regex::new("[ \t]+").unwrap());
    let text;
    let mut s = source;
    if source.contains('<') {
        let tree = Markup::parse_explicit(source);
        if tree.descendants(ROOT).any(|id| {
            matches!(
                tree[id].name.as_str(),
                "a" | "b"
                    | "blockquote"
                    | "br"
                    | "code"
                    | "div"
                    | "em"
                    | "eq"
                    | "i"
                    | "li"
                    | "ol"
                    | "p"
                    | "pre"
                    | "span"
                    | "strong"
                    | "sub"
                    | "sup"
                    | "table"
                    | "u"
                    | "ul"
            )
        }) {
            text = tree.text(ROOT, "\n", false);
            s = &text;
        }
    }
    BLANK.replace_all(s, " ").trim_matches(is_space).to_owned()
}
/// 区分未设置素材和存在但解析失败两种情况。
fn has_image(b: &Block) -> bool {
    b.image_path.is_some() || b.image_base64.is_some() || b.image_url.is_some()
}
/// 目录外层已经是链接时去除内部链接包装，保留所有文字与样式。
fn entry(spans: &[InlineSpan], anchor: Option<&str>) -> Vec<InlineSpan> {
    if let Some(a) = anchor.filter(|a| !a.is_empty())
        && !spans.is_empty()
    {
        let content = spans
            .iter()
            .flat_map(|s| match s {
                InlineSpan::Hyperlink { content, .. } => content.as_slice(),
                _ => std::slice::from_ref(s),
            })
            .cloned()
            .collect();
        vec![InlineSpan::Hyperlink {
            url: format!("#{a}"),
            content,
        }]
    } else {
        spans.to_vec()
    }
}

impl Context<'_> {
    /// 只对含可见文字的块附加书签，目录引用另行处理。
    pub fn block(
        &mut self,
        b: &Block,
        page: usize,
        joined: Option<&[InlineSpan]>,
        index_entry: bool,
    ) -> Vec<Flow> {
        use BlockType::*;
        let loc = Location::new(page, b);
        let spans = joined.unwrap_or_else(|| b.spans());
        let anchor = b
            .anchor
            .as_deref()
            .filter(|_| !inline_text(b.spans()).trim_matches(is_space).is_empty());
        if index_entry && matches!(b.kind, Text | DocTitle | ParagraphTitle) {
            return vec![self.paragraph(loc, &entry(spans, b.anchor.as_deref()), BODY, None)];
        }
        let mut output = vec![];
        let flow = match b.kind {
            Text | RefText => self.paragraph(loc, spans, BODY, anchor),
            ParagraphTitle | DocTitle => {
                self.paragraph(loc, spans, heading(b.level.unwrap_or(1)), anchor)
            }
            PageFootnote => self.paragraph(
                loc,
                spans,
                Style {
                    preserve: matches!(self.suffix, FileSuffix::Doc | FileSuffix::Docx)
                        && b.anchor.as_ref().is_some_and(|a| !a.is_empty()),
                    ..FOOTNOTE
                },
                anchor,
            ),
            kind if PAGE_AUXILIARY_BLOCK_TYPES.contains(&kind) => {
                self.paragraph(loc, spans, FOOTNOTE, None)
            }
            Equation => return self.equation(b, loc),
            List | Index if !self.original || b.kind == List => {
                self.list(b, page, 0, &mut output);
                return output;
            }
            Image | Code | Chart | Table | Index => {
                for child in b.children() {
                    let at = Location::new(page, child);
                    if self.original {
                        output.extend(self.block(child, page, None, b.kind == Index));
                        continue;
                    }
                    match child.kind {
                        ImageBody => {
                            let text = plain_html(child.text().unwrap_or_default());
                            let alt = if text.is_empty() {
                                b.sub_type
                                    .as_deref()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or("image")
                            } else {
                                &text
                            };
                            let (flow, ok) = self.image_or_placeholder(child, at, alt);
                            output.push(flow);
                            if !ok && child.text().is_some_and(|s| !s.trim().is_empty()) {
                                output.push(self.plain(at, &text, FOOTNOTE))
                            }
                        }
                        TableBody => self.reflow_table(child, at, &mut output),
                        ChartBody => self.chart(
                            child,
                            at,
                            b.sub_type.as_deref().unwrap_or("chart"),
                            &mut output,
                        ),
                        _ => output.extend(self.block(child, page, None, false)),
                    }
                }
                return output;
            }
            CodeBody => self.plain(loc, b.text().unwrap_or_default(), CODE),
            AlgorithmBody => self.paragraph(loc, spans, CODE, None),
            TableBody => match Template::parse(b.text().unwrap_or_default(), false) {
                Ok(template) => Flow::new(
                    Kind::Spatial(Box::new(Spatial::new(template, b, loc, self.angle(loc)))),
                    0.,
                    0.,
                    0.,
                    0.,
                ),
                Err(e) => self.table_fallback(b, loc, self.available, &e),
            },
            ChartBody | ImageBody => {
                if has_image(b)
                    && let Some(p) = self.prepare(b, loc)
                {
                    return vec![self.block_image(p, b, loc, self.available)];
                }
                let s = b.text().unwrap_or_default();
                if b.kind == ChartBody {
                    loc.report(
                        &mut self.diagnostics,
                        "pdf_layout_visual_fallback",
                        "Region image unavailable; rendering structured content",
                    );
                    if s.to_ascii_lowercase().contains("<table")
                        && let Some(tables) = self.html_tables(s, loc, false)
                    {
                        return tables;
                    }
                    if !s.trim().is_empty() {
                        return vec![self.plain(loc, &plain_html(s), SPATIAL)];
                    }
                }
                self.placeholder(loc, "image unavailable", None, self.available[0])
            }
            _ => self.paragraph(
                loc,
                spans,
                if b.kind.as_str().ends_with("caption") {
                    CAPTION
                } else {
                    FOOTNOTE
                },
                anchor,
            ),
        };
        vec![flow]
    }
    /// 递归输出目录与列表，参考文献缺少编号时才补项目符号。
    fn list(&mut self, b: &Block, page: usize, depth: usize, out: &mut Vec<Flow>) {
        let index = b.kind == BlockType::Index;
        let bullet = !index && reference_list_needs_bullets(b);
        for item in b.children() {
            if item.kind == b.kind {
                self.list(item, page, depth + 1, out);
                continue;
            }
            let mut spans;
            let (step, first) = if index {
                let text = strip_index_page_tail(item.spans());
                if text.is_empty() {
                    continue;
                }
                spans = vec![InlineSpan::text("• ")];
                spans.extend(entry(&text, item.anchor.as_deref()));
                (1, -10.)
            } else {
                spans = item.spans().to_vec();
                let mut marker = parse_list_item_marker(&spans).marker.is_some();
                if bullet && !marker && !inline_text(&spans).trim().is_empty() {
                    spans.insert(0, InlineSpan::text("- "));
                    marker = true
                }
                if marker { (1, -14.) } else { (0, 0.) }
            };
            out.push(self.paragraph(
                Location::new(page, item),
                &spans,
                Style {
                    indent: (depth + step) as f64 * 14.,
                    first,
                    after: 3.,
                    ..BODY
                },
                None,
            ))
        }
    }
    /// 渲染独立公式与可选编号。对 TeX 文档的超高多行式按完整行拆页。
    fn display(&mut self, content: &str, loc: Location) -> Result<Vec<Flow>, String> {
        let (formula, tag) = split_formula_tag(content);
        let main = self.formulas.get(
            if formula.is_empty() { content } else { formula },
            false,
            BODY.size,
        )?;
        let tag = tag
            .filter(|s| !s.is_empty())
            .map(|tag| {
                let src = if TAG_TEXT.is_match(tag) {
                    format!(r"\mathrm{{({tag})}}")
                } else {
                    format!("({tag})")
                };
                self.formulas.get(&src, true, BODY.size)
            })
            .transpose()?;
        let page_height = (self.suffix == FileSuffix::Tex).then_some(self.available[1]);
        let vectors = if let Some(h) = page_height
            && tag.is_none()
            && main.height * (self.available[0] / main.width).min(1.) > h
        {
            main.display_rows(formula, BODY.size, h)
                .unwrap_or_else(|| vec![main])
        } else {
            vec![main]
        };
        Ok(vectors
            .into_iter()
            .map(|main| {
                Flow::display(
                    Display {
                        main,
                        tag: tag.clone(),
                        page_height,
                    },
                    loc,
                )
            })
            .collect())
    }
    /// 公式依次尝试矢量、图片、可见文本，最后输出带来源的占位。
    fn equation(&mut self, b: &Block, loc: Location) -> Vec<Flow> {
        let s = b.text().unwrap_or_default().trim_matches(is_space);
        if !s.is_empty() {
            match self.display(s, loc) {
                Ok(items) => return items,
                Err(e) => loc.report(&mut self.diagnostics, "pdf_formula_fallback", e),
            }
        }
        if has_image(b)
            && let Some(img) = self.prepare(b, loc)
        {
            return vec![self.block_image(img, b, loc, self.available)];
        }
        vec![if s.is_empty() {
            self.placeholder(loc, "formula unavailable", None, self.available[0])
        } else {
            self.plain(loc, &expand_tabs(s), FALLBACK)
        }]
    }
    /// 从公开图片入口准备素材。错误记录源位置以保留可降级语义。
    fn prepare(&mut self, b: &Block, loc: Location) -> Option<Prepared> {
        match raster::block(b, self.sources, RenderFormat::Pdf) {
            Ok(p) => Some(p),
            Err(e) => {
                loc.report(&mut self.diagnostics, "pdf_image_unavailable", e);
                None
            }
        }
    }
    /// 根据固定区域角度和可用高度缩放图片，重排时使用源包围盒宽度。
    fn block_image(&self, p: Prepared, b: &Block, loc: Location, area: [f64; 2]) -> Flow {
        let [width, height] = area;
        if self.original {
            let angle = self.angle(loc);
            let ratio = if matches!(angle, 90 | 270) {
                p.width as f64 / p.height as f64
            } else {
                p.height as f64 / p.width as f64
            };
            let h = width * ratio;
            let scale = (height / h).min(1.);
            Flow::new(
                Kind::Image(Box::new(p), angle),
                width * scale,
                h * scale,
                0.,
                0.,
            )
        } else {
            self.image(p, width, b.bbox.map(|r| r[2] - r[0]), false)
        }
    }
    /// 重排图片使用 96 DPI 的自然宽度，保留最小可见宽度和竖向余白。
    pub fn image(&self, p: Prepared, available: f64, fraction: Option<f64>, spatial: bool) -> Flow {
        let natural = p.width as f64 * 0.75;
        let mut w = fraction.map_or(natural, |f| available * f).min(available);
        if !spatial {
            w = w.max((5. * MM).min(available))
        }
        let mut h = w * p.height as f64 / p.width as f64;
        if !spatial && h > self.available[1] - 10. {
            let ratio = (self.available[1] - 10.).max(0.001) / h;
            h *= ratio;
            w *= ratio
        }
        let gap = if spatial { 0. } else { 5. };
        Flow::new(Kind::Image(Box::new(p), 0), w, h, gap, gap)
    }
    /// 纯远程图片保留 URL，排版器不主动联网。
    fn image_or_placeholder(&mut self, b: &Block, loc: Location, alt: &str) -> (Flow, bool) {
        if let Some(img) = self.prepare(b, loc) {
            return (self.block_image(img, b, loc, self.available), true);
        }
        let url = b
            .image_url
            .as_deref()
            .filter(|_| b.image_base64.is_none() && b.image_path.is_none());
        (
            self.placeholder(
                loc,
                &format!("image unavailable: {alt}"),
                url,
                self.available[0],
            ),
            false,
        )
    }
    /// 固定区域内显示紧凑标签，重排模式使用含源位置的占位框。
    pub fn placeholder(
        &mut self,
        loc: Location,
        label: &str,
        url: Option<&str>,
        width: f64,
    ) -> Flow {
        loc.report(&mut self.diagnostics, "pdf_content_placeholder", label);
        let label = if self.original {
            label.to_owned()
        } else {
            label.split_whitespace().collect::<Vec<_>>().join(" ")
        };
        let label = if label.is_empty() {
            "content unavailable".into()
        } else {
            label.chars().take(320).collect::<String>()
        };
        let mut spans = vec![InlineSpan::text(label)];
        if self.original
            && let Some(url) = url.filter(|s| !s.is_empty())
        {
            spans = vec![InlineSpan::Hyperlink {
                url: url.into(),
                content: spans,
            }]
        }
        let mut p = Paragraph::new(self, loc, &spans, PLACEHOLDER, None, width);
        if self.original {
            p.placeholder = true;
            Flow::paragraph(p)
        } else {
            Flow::placeholder(p, width.min(self.available[0]).max(1.), url)
        }
    }
    /// 表格降级时显式标注来源，不丢失原始图片或可见文字。
    pub fn table_fallback(
        &mut self,
        b: &Block,
        loc: Location,
        area: [f64; 2],
        reason: &str,
    ) -> Flow {
        loc.report(&mut self.diagnostics, "pdf_table_fallback", reason);
        if has_image(b)
            && let Some(img) = self.prepare(b, loc)
        {
            let angle = self.angle(loc);
            loc.report(
                &mut self.diagnostics,
                "pdf_table_source",
                format_args!("source=image, angle={angle}"),
            );
            return self.block_image(img, b, loc, area);
        }
        if let Some(content) = b.text().filter(|s| !s.trim().is_empty()) {
            loc.report(&mut self.diagnostics, "pdf_table_source", "source=text");
            return self.plain(loc, &plain_html(content), SPATIAL);
        }
        loc.report(
            &mut self.diagnostics,
            "pdf_table_source",
            "source=placeholder",
        );
        self.placeholder(loc, "table unavailable", None, area[0])
    }
    /// 表格结构或宽度错误在当前块降级，保留其他块。
    fn html_tables(&mut self, html: &str, loc: Location, split: bool) -> Option<Vec<Flow>> {
        match Template::parse(html, split).and_then(|t| t.build(self, loc, self.available[0], None))
        {
            Ok(tables) => Some(tables.into_iter().map(Flow::table).collect()),
            Err(e) => {
                loc.report(&mut self.diagnostics, "pdf_table_fallback", e);
                None
            }
        }
    }
    /// 重排模式支持宽表分片，无法物化时先查图片，再保留纯文字和诊断占位。
    fn reflow_table(&mut self, b: &Block, loc: Location, out: &mut Vec<Flow>) {
        let source = b.text().unwrap_or_default();
        let s = source.trim_matches(is_space);
        if !s.is_empty() && TABLE_TAG.is_match(s) {
            if let Some(tables) = self.html_tables(s, loc, true) {
                out.extend(tables);
                return;
            }
            if has_image(b)
                && let Some(p) = self.prepare(b, loc)
            {
                out.push(self.block_image(p, b, loc, self.available));
                return;
            }
            let plain = plain_html(s);
            if !plain.is_empty() {
                out.push(self.plain(loc, &plain, SPATIAL))
            }
            out.push(self.placeholder(loc, "table unavailable", None, self.available[0]));
        } else if s.is_empty() {
            out.push(self.image_or_placeholder(b, loc, "table").0)
        } else {
            out.push(self.plain(loc, source, SPATIAL))
        }
    }
    /// 图表既可显示图片也可带结构化数据，只有图像缺失时补回描述文字。
    fn chart(&mut self, b: &Block, loc: Location, alt: &str, out: &mut Vec<Flow>) {
        let mut drawn = false;
        if has_image(b) {
            let (flow, ok) =
                self.image_or_placeholder(b, loc, if alt.is_empty() { "chart" } else { alt });
            drawn = ok;
            out.push(flow)
        }
        let s = b.text().unwrap_or_default().trim_matches(is_space);
        if TABLE_TAG.is_match(s) {
            if let Some(t) = self.html_tables(s, loc, true) {
                out.extend(t)
            } else if !drawn {
                out.push(self.plain(
                    loc,
                    &plain_html(s),
                    Style {
                        preserve: true,
                        ..BODY
                    },
                ))
            }
        } else if !s.is_empty() && !drawn {
            out.push(self.plain(loc, &plain_html(s), BODY))
        } else if !has_image(b) && s.is_empty() {
            out.push(self.placeholder(loc, "chart unavailable", None, self.available[0]))
        }
    }
}
