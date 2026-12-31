//! 生成一份具备结构化导航、静态正文和内嵌素材的 EPUB 3.3 文档。
mod assets;
mod inline;
mod lists;
mod markup;
mod navigation;
mod package;
mod visual;

use crate::{
    EpubRenderOptions, RenderMode, formula,
    planner::{PlannedBlock, build_render_plan},
    xml::Element,
};
use assets::Registry;
use docvortex_common::unicode::is_space;
use docvortex_schema::{BlockType::*, MiddleJson, PAGE_AUXILIARY_BLOCK_TYPES, Result, inline_text};
use navigation::Anchors;

struct Renderer<'a> {
    assets: Registry<'a>,
    anchors: Anchors,
    math: bool,
}
/// 使用单一阅读顺序输出电子书，不在连续段落中制造物理页边界。
pub fn render_epub(middle: &MiddleJson, options: &EpubRenderOptions<'_>) -> Result<Vec<u8>> {
    render_with_cache(middle, options, None)
}
/// EPUB 的成员命名和引用登记仍只属于当前书籍。
pub(super) fn render_with_cache(
    middle: &MiddleJson,
    options: &EpubRenderOptions<'_>,
    cache: Option<&crate::WebpCache>,
) -> Result<Vec<u8>> {
    let meta = package::metadata(middle, options)?;
    let mut renderer = Renderer {
        assets: Registry::new(crate::raster::Sources {
            resolver: options.asset_resolver,
            cache,
        }),
        anchors: Anchors::new(middle),
        math: false,
    };
    let mut article = Element::new("article")
        .attr("id", "content-start")
        .attr("class", "docvortex-document");
    for item in build_render_plan(middle, RenderMode::Default, false)
        .into_iter()
        .flatten()
    {
        if item.removed || PAGE_AUXILIARY_BLOCK_TYPES.contains(&item.block.kind) {
            continue;
        }
        if let Some(content) = renderer.block(&item) {
            let mut wrap = Element::new("div")
                .attr("class", "docvortex-block")
                .attr("data-page-idx", item.page_idx.to_string())
                .attr("data-block-type", item.block.kind.as_str());
            if let Some(n) = item.block.index {
                wrap.set("data-block-index", n.to_string())
            }
            wrap.push(content);
            article.push(wrap);
        }
    }
    let mut body = Element::new("body").attr("class", "docvortex-epub-body");
    body.push(article);
    let xhtml = package::xhtml(&meta, body, false)?;
    let nav = renderer.anchors.navigation(middle, &meta.title);
    package::package(&meta, &nav, &xhtml, &renderer.assets, renderer.math)
}
impl Renderer<'_> {
    /// 全局登记实际写出的 MathML；未知表达式只显示其输入原文。
    fn equation(&mut self, parent: &mut Element, source: &str, display: bool) {
        let src = source.trim_matches(is_space);
        if src.is_empty() {
            return;
        }
        match formula::mathml(src, display) {
            Ok(xml) => {
                self.math = true;
                parent.raw(&xml)
            }
            Err(_) => {
                let kind = if display { "block" } else { "inline" };
                let mut code = Element::new("code").attr(
                    "class",
                    format!("docvortex-latex-fallback docvortex-latex-fallback--{kind}"),
                );
                code.text(src);
                parent.push(code)
            }
        }
    }
    /// 根据协议块选择 XHTML 语义节点，只有可见内容进入正文。
    fn block(&mut self, item: &PlannedBlock<'_>) -> Option<Element> {
        let block = &item.block;
        let mut element = match block.kind {
            Text | RefText => Element::new("p").attr(
                "class",
                if block.kind == Text {
                    "docvortex-text"
                } else {
                    "docvortex-ref-text"
                },
            ),
            PageFootnote => Element::new("aside")
                .attr("class", "docvortex-page-footnote")
                .attr("epub:type", "footnote")
                .attr("role", "doc-footnote"),
            DocTitle | ParagraphTitle => {
                if inline_text(block.spans()).trim_matches(is_space).is_empty() {
                    return None;
                }
                let level = block.level.unwrap_or(1).clamp(1, 6);
                Element::new(&format!("h{level}")).attr(
                    "class",
                    format!("docvortex-heading docvortex-heading--{level}"),
                )
            }
            Equation => {
                let mut formula = Element::new("div").attr("class", "docvortex-equation");
                if let Some(text) = block
                    .text()
                    .filter(|s| !s.trim_matches(is_space).is_empty())
                {
                    self.equation(&mut formula, text, true)
                } else if let Some(src) = self.assets.block(block) {
                    formula.push(Element::new("img").attr("src", src).attr("alt", "formula"))
                }
                return formula.visible().then_some(formula);
            }
            List => return self.list(block),
            Index => {
                let mut nav = Element::new("nav")
                    .attr("class", "docvortex-index")
                    .attr("aria-label", "Table of contents");
                nav.push(self.list(block)?);
                return Some(nav);
            }
            Image | Chart | Code | Table => return self.figure(block),
            _ => return None,
        };
        if let Some(id) = self.anchors.block(item.page_idx, block) {
            element.set("id", id)
        }
        if matches!(block.kind, Text | RefText) && !item.text_contents.is_empty() {
            self.spans(&mut element, &item.joined(), false, false)
        } else {
            self.spans(&mut element, block.spans(), false, false)
        }
        element.visible().then_some(element)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::{Cursor, Read};
    use zip::{CompressionMethod, ZipArchive};

    /// 固定时区时生成可复现文件，目录、链接、数学标志及 ZIP 时间相互吻合。
    #[test]
    fn package_consistency() {
        let doc=MiddleJson::from_dict(json!({
            "is_full_document":true,"schema":"docvortex.middle","schema_version":"2.1","metadata":{"file_suffix":"docx","producer":{"name":"docvortex","version":"test"}},
            "pages":[{"page_idx":0,"blocks":[
                {"type":"paragraph_title","index":0,"level":2,"anchor":"sec","content":[{"type":"text","content":"A & B"}]},
                {"type":"text","index":1,"content":[{"type":"hyperlink","url":"#sec","content":[{"type":"text","content":"回到章节"}]},{"type":"equation_inline","content":"x^2"}]}
            ]}]
        })).unwrap();
        let opts = EpubRenderOptions {
            title: Some("电子书".into()),
            authors: vec!["A & B".into()],
            modified_at: Some("2026-05-03T10:44:17+08:00".parse().unwrap()),
            ..Default::default()
        };
        let buf = render_epub(&doc, &opts).unwrap();
        assert_eq!(buf, render_epub(&doc, &opts).unwrap());
        let mut z = ZipArchive::new(Cursor::new(buf)).unwrap();
        assert_eq!(z.by_index(0).unwrap().name(), "mimetype");
        assert_eq!(
            z.by_index(0).unwrap().compression(),
            CompressionMethod::Stored
        );
        let mut load = |name: &str| {
            let mut s = String::new();
            z.by_name(name).unwrap().read_to_string(&mut s).unwrap();
            roxmltree::Document::parse(&s.replace("<!DOCTYPE html>", "")).unwrap();
            s
        };
        let opf = load("EPUB/package.opf");
        assert!(
            opf.contains("2026-05-03T02:44:17Z")
                && opf.contains("A &amp; B")
                && opf.contains("mathml")
        );
        assert!(load("EPUB/nav.xhtml").contains("text/content.xhtml#sec"));
        let content = load("EPUB/text/content.xhtml");
        assert!(
            content.contains("id=\"sec\"")
                && content.contains("href=\"#sec\"")
                && content.contains("<msup>")
        );
    }
}
