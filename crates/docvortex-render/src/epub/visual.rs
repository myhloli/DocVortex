//! 图、表、图表与代码都保留原始说明顺序。
use super::{
    Renderer,
    inline::text,
    markup::{plain, supported},
};
use crate::xml::Element;
use docvortex_common::unicode::is_space;
use docvortex_schema::{Block, BlockType::*};

/// 语言标签只拼入允许的 ASCII 语言标识。
fn language(value: &str) -> Option<String> {
    let s = value.trim().to_lowercase().replace('_', "-");
    ((1..=32).contains(&s.len())
        && !s.starts_with('-')
        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'))
    .then_some(s)
}
impl Renderer<'_> {
    /// 对题注和脚注使用不同类名，只在首个可见说明上生成 id。
    fn annotation(&mut self, b: &Block) -> Element {
        let name = b.kind.as_str();
        let role = if name.ends_with("caption") {
            "docvortex-caption"
        } else {
            "docvortex-footnote"
        };
        let mut result = Element::new("p").attr(
            "class",
            format!("{role} {role}--{}", name.replace('_', "-")),
        );
        self.spans(&mut result, b.spans(), false, false);
        if result.visible()
            && let Some(id) = self.anchors.annotation(b)
        {
            result.set("id", id)
        }
        result
    }
    /// 根据块类型区分标记表格、预格式化内容、图片替代文本和图表数据。
    fn visual_body(&mut self, parent: &Block, b: &Block) -> Element {
        let kind = parent.kind.as_str();
        let mut div = Element::new("div").attr(
            "class",
            format!("docvortex-visual-body docvortex-visual-body--{kind}"),
        );
        let source = b.text().unwrap_or_default();
        let has_text = !source.trim_matches(is_space).is_empty();
        match b.kind {
            TableBody => {
                if has_text {
                    if supported(source) {
                        self.markup(&mut div, source)
                    } else {
                        let mut pre = Element::new("pre").attr("class", "docvortex-table-text");
                        pre.text(source);
                        div.push(pre)
                    }
                }
                if !div.visible()
                    && let Some(url) = self.assets.block(b)
                {
                    div.push(
                        Element::new("img")
                            .attr("src", url)
                            .attr("alt", "table")
                            .attr("class", "docvortex-table-image"),
                    )
                }
            }
            CodeBody => {
                let mut pre = Element::new("pre").attr("class", "docvortex-code");
                let mut code = Element::new("code");
                if let Some(lang) = parent.guess_lang.as_deref().and_then(language) {
                    code.set("class", format!("language-{lang}"))
                }
                code.text(source);
                pre.push(code);
                div.push(pre)
            }
            AlgorithmBody => {
                let mut content = Element::new("div").attr("class", "docvortex-algorithm");
                self.spans(&mut content, b.spans(), true, true);
                div.push(content)
            }
            _ => {
                let chart = b.kind == ChartBody;
                if let Some(url) = self.assets.block(b) {
                    let label = if chart { String::new() } else { plain(source) };
                    let alt = if label.is_empty() {
                        parent
                            .sub_type
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .unwrap_or(kind)
                    } else {
                        &label
                    };
                    let class = if chart {
                        "docvortex-chart-image"
                    } else {
                        "docvortex-image"
                    };
                    div.push(
                        Element::new("img")
                            .attr("src", url)
                            .attr("alt", alt)
                            .attr("class", class),
                    )
                }
                if has_text {
                    let mut content =
                        Element::new("div").attr("class", format!("docvortex-{kind}-content"));
                    if supported(source) {
                        self.markup(&mut content, source)
                    } else if chart {
                        let mut pre = Element::new("pre");
                        pre.text(source);
                        content.push(pre)
                    } else {
                        text(&mut content, source, false)
                    }
                    if content.visible() {
                        div.push(content)
                    }
                }
            }
        }
        div
    }
    /// 组合可见的视觉主体及其所有前后说明。
    pub(super) fn figure(&mut self, b: &Block) -> Option<Element> {
        let mut figure = Element::new("figure").attr(
            "class",
            format!("docvortex-figure docvortex-figure--{}", b.kind.as_str()),
        );
        for child in b.children() {
            let element = if child.kind.is_body() {
                self.visual_body(b, child)
            } else {
                self.annotation(child)
            };
            if element.visible() {
                figure.push(element)
            }
        }
        figure.visible().then_some(figure)
    }
}
