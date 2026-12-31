//! DOCX 写入器。段落和表格来自同一个阅读计划，书签和图片关系仅在本次输出内有效。
mod inline;
mod package;
mod picture;
mod table;

use crate::{
    DocxRenderOptions, RenderMode, formula,
    fragments::{parse_list_item_marker, strip_index_page_tail},
    planner::{PlannedBlock, build_render_plan},
};
use docvortex_common::{
    markup::{Markup, ROOT},
    unicode::is_space,
};
pub use docvortex_schema::DocxRenderError;
use docvortex_schema::{
    Block, BlockType::*, InlineSpan, MiddleJson, PAGE_AUXILIARY_BLOCK_TYPES, Result,
};
use inline::{Bookmarks, paragraph, simple};
use package::Package;
use regex::Regex;
use std::sync::LazyLock;
const WIDTH: usize = 9638;
const WIDTH_EMU: usize = WIDTH * 635;
const FOOTNOTE: &str = "DocVortexFootnote";
type Rendered = std::result::Result<String, String>;
struct Renderer<'a> {
    bookmarks: Bookmarks,
    package: Package,
    sources: crate::raster::Sources<'a>,
}

/// 单次构建独立文档。顶层错误通过 DocumentError.docx 提供原始的三个定位字段。
pub fn render_docx(middle: &MiddleJson, options: &DocxRenderOptions<'_>) -> Result<Vec<u8>> {
    render_with_cache(middle, options, None)
}
/// 在单独的 Word 包中复用本次导出的转码结果。
pub(super) fn render_with_cache(
    middle: &MiddleJson,
    options: &DocxRenderOptions<'_>,
    cache: Option<&crate::WebpCache>,
) -> Result<Vec<u8>> {
    let mut renderer = Renderer {
        bookmarks: Bookmarks::new(middle),
        package: Package::default(),
        sources: crate::raster::Sources {
            resolver: options.asset_resolver,
            cache,
        },
    };
    let mut body = String::new();
    for item in build_render_plan(middle, RenderMode::Default, false)
        .into_iter()
        .flatten()
    {
        if item.removed || PAGE_AUXILIARY_BLOCK_TYPES.contains(&item.block.kind) {
            continue;
        }
        let part = renderer.write(&item).map_err(|reason| {
            DocxRenderError::new(&reason, item.page_idx, item.block.index, item.block.kind)
        })?;
        body.push_str(&part)
    }
    renderer.package.finish(body)
}
/// 将毫米按 Word 的 twip 精度取整，累积层级后再取整。
fn twips(mm: usize) -> usize {
    (mm * 7200 + 63) / 127
}
/// 判断是否有明确声明的图片来源，远程链接也能形成可访问的替代文本。
fn has_image(b: &Block) -> bool {
    b.image_url.is_some() || b.image_path.is_some() || b.image_base64.is_some()
}
/// 清除 alt 描述中的 HTML 标记，保留可见文字边界。
fn alt_text(parent: &Block, child: &Block) -> String {
    let text = Markup::parse_explicit(child.text().unwrap_or_default()).text(ROOT, " ", true);
    if text.is_empty() {
        parent
            .sub_type
            .as_deref()
            .filter(|v| !v.is_empty())
            .unwrap_or(parent.kind.as_str())
            .into()
    } else {
        text
    }
}
impl Renderer<'_> {
    /// 每个受支持的顶层块由独立分支写入，不在物理页间添加额外空行。
    fn write(&mut self, item: &PlannedBlock<'_>) -> Rendered {
        let b = &item.block;
        match b.kind {
            Text | RefText => {
                let content = if item.text_contents.is_empty() {
                    self.inline(b.spans(), false)
                } else {
                    self.inline(&item.joined(), false)
                };
                let content = if b.kind == Text {
                    self.bookmarks.attach(b, content)
                } else {
                    content
                };
                Ok(paragraph("", "", &content))
            }
            DocTitle | ParagraphTitle | PageFootnote => {
                let style = if b.kind == PageFootnote {
                    FOOTNOTE.into()
                } else {
                    format!("Heading{}", b.level.unwrap_or(1).clamp(1, 9))
                };
                Ok(self.annotated(b, &style))
            }
            List | Index => Ok(self.items(b, 0)),
            Equation => self.equation(b),
            Image | Chart | Code | Table => {
                let mut out = String::new();
                for child in b.children() {
                    if child.kind.is_body() {
                        out.push_str(&self.visual(b, child)?)
                    } else {
                        let style = if child.kind.as_str().ends_with("caption") {
                            "DocVortexCaption"
                        } else {
                            FOOTNOTE
                        };
                        out.push_str(&self.annotated(child, style));
                    }
                }
                Ok(out)
            }
            _ => Err(format!("Unsupported PageBlock type: {}", b.kind)),
        }
    }
    /// 可定位的标题、注释和脚注使用正文相同的链接和公式逻辑。
    fn annotated(&mut self, b: &Block, style: &str) -> String {
        let body = self.inline(b.spans(), false);
        paragraph(style, "", &self.bookmarks.attach(b, body))
    }
    /// 按逻辑嵌套缩进。列表保留原编号，目录去掉印刷页码并建立内部跳转。
    fn items(&mut self, b: &Block, depth: usize) -> String {
        let mut out = String::new();
        for child in b.children() {
            if child.kind == b.kind {
                out.push_str(&self.items(child, depth + 1));
                continue;
            }
            let mut width = depth;
            let mut hanging = String::new();
            let content = if b.kind == Index {
                let spans = strip_index_page_tail(child.spans());
                if spans.is_empty() {
                    continue;
                }
                width += 1;
                hanging = format!(r#" w:hanging="{}""#, twips(4));
                simple("• ") + &self.internal(child.anchor.as_deref().unwrap_or_default(), &spans)
            } else {
                if parse_list_item_marker(child.spans()).marker.is_some() {
                    width += 1;
                    hanging = format!(r#" w:hanging="{}""#, twips(6));
                }
                self.inline(child.spans(), false)
            };
            out.push_str(&paragraph(
                "",
                &format!(r#"<w:ind w:left="{}"{hanging}/>"#, twips(width * 6)),
                &content,
            ));
        }
        out
    }
    /// 原生公式优先，保留独立编号。解析失败后依次尝试图片及可见 LaTeX。
    fn equation(&mut self, b: &Block) -> Rendered {
        let value = b.text().unwrap_or_default().trim_matches(is_space);
        if !value.is_empty() {
            let (math, tag) = formula::split_formula_tag(value);
            if let Ok(node) = formula::omml(math, true) {
                return display(&node, tag);
            }
        }
        if has_image(b) {
            let image = self.block_image(b, "formula");
            if image.is_ok() || value.is_empty() {
                return image;
            }
        }
        if value.is_empty() {
            return Err("Equation does not contain usable LaTeX or image".into());
        }
        Ok(paragraph("DocVortexFormulaFallback", "", &simple(value)))
    }
    /// 区分空间表格、可编辑表格、图表数据、代码与算法，保持题注实际顺序。
    fn visual(&mut self, parent: &Block, b: &Block) -> Rendered {
        static TABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new("(?i)<table\\b").unwrap());
        let text = b.text().unwrap_or_default();
        let blank = text.trim_matches(is_space).is_empty();
        match b.kind {
            ImageBody => self.block_image(b, &alt_text(parent, b)),
            TableBody => {
                if TABLE.is_match(text) {
                    let table = self.tables(text);
                    if table.is_ok() {
                        return table;
                    }
                    if !has_image(b) {
                        return Err(
                            "HTML table cannot be materialized and has no image fallback".into(),
                        );
                    }
                } else if !blank {
                    return Ok(paragraph("DocVortexSpatialTable", "", &simple(text)));
                } else if !has_image(b) {
                    return Err("Spatial table does not contain text content or image".into());
                }
                self.block_image(b, "table")
            }
            ChartBody => {
                let mut out = if has_image(b) {
                    self.block_image(b, &alt_text(parent, b))?
                } else {
                    String::new()
                };
                if TABLE.is_match(text) {
                    match self.tables(text) {
                        Ok(part) => out.push_str(&part),
                        Err(e) if out.is_empty() => {
                            return Err(e);
                        }
                        Err(_) => (),
                    }
                } else if out.is_empty() {
                    if blank {
                        return Err("Chart does not contain image or structured content".into());
                    }
                    out = paragraph("", "", &self.inline(&[InlineSpan::text(text)], false))
                }
                Ok(out)
            }
            CodeBody => Ok(paragraph("DocVortexCode", "", &simple(text))),
            AlgorithmBody => Ok(paragraph(
                "DocVortexCode",
                "",
                &self.inline(b.spans(), false),
            )),
            _ => Err(format!("Unsupported {} child: {}", parent.kind, b.kind)),
        }
    }
}
/// 中间对齐的独立公式使用原生段落，带编号时使用两处制表位分离正文和编号。
fn display(xml: &str, tag: Option<&str>) -> Rendered {
    const SPACE: &str = r#"<w:spacing w:before="80" w:after="100"/>"#;
    const TAB: &str = "<w:r><w:tab/></w:r>";
    let doc = roxmltree::Document::parse(xml).map_err(|e| e.to_string())?;
    let formula = doc
        .descendants()
        .find(|n| n.tag_name().name() == "oMath")
        .ok_or("Display OMML does not contain m:oMath")?;
    let node = &xml[formula.range()];
    if let Some(value) = tag {
        let label = if value.starts_with('(') && value.ends_with(')') {
            simple(value)
        } else {
            simple(&format!("({value})"))
        };
        let tabs = format!(
            r#"<w:tabs><w:tab w:pos="{}" w:val="center"/><w:tab w:pos="{WIDTH}" w:val="right"/></w:tabs>{SPACE}"#,
            WIDTH / 2
        );
        Ok(paragraph("", &tabs, &format!("{TAB}{node}{TAB}{label}")))
    } else {
        Ok(paragraph(
            "",
            SPACE,
            &format!(
                r#"<m:oMathPara><m:oMathParaPr><m:jc m:val="center"/></m:oMathParaPr>{node}</m:oMathPara>"#
            ),
        ))
    }
}

#[cfg(test)]
mod tests;
