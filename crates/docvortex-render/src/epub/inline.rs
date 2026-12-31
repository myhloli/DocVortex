//! EPUB 行内文字、样式、代码、脚注和数学。
use super::Renderer;
use crate::xml::Element;
use docvortex_schema::{InlineSpan, InlineStyle};

/// 正文换行显式形成 br，代码、算法与嵌入片段保留原行分隔。
pub(super) fn text(node: &mut Element, content: &str, preserve: bool) {
    let value = content.replace("\r\n", "\n").replace('\r', "\n");
    if preserve {
        node.text(&value);
        return;
    }
    for (i, part) in value.split('\n').enumerate() {
        if i > 0 {
            node.push(Element::new("br"))
        }
        node.text(part)
    }
}
/// 以固定的内外顺序组合文本样式，显式保留空格、制表符和行边缘。
fn styled(content: &str, styles: &[InlineStyle], preserve: bool) -> Element {
    use InlineStyle::*;
    let mut current = Element::default();
    text(&mut current, content, preserve);
    for (style, tag) in [
        (Subscript, "sub"),
        (Superscript, "sup"),
        (Underline, "u"),
        (Bold, "strong"),
        (Italic, "em"),
        (Strikethrough, "s"),
        (Emphasis, "span"),
    ] {
        if !styles.contains(&style) {
            continue;
        }
        let mut wrap = Element::new(tag);
        if style == Emphasis {
            wrap.set("class", "docvortex-text-emphasis")
        }
        wrap.push(current);
        current = wrap;
    }
    if content.trim_matches([' ', '\t', '\n']) != content
        || content.contains("  ")
        || content.contains(['\t', '\n'])
    {
        let mut outer = Element::new("span").attr("class", "docvortex-preserve-whitespace");
        outer.push(current);
        current = outer;
    }
    current
}
impl Renderer<'_> {
    /// 逐节点写出链接内外的真实内容，算法中相邻的公式用空格分隔。
    pub(super) fn spans(
        &mut self,
        parent: &mut Element,
        spans: &[InlineSpan],
        preserve: bool,
        separate: bool,
    ) {
        let mut previous = false;
        for span in spans {
            let equation = matches!(span, InlineSpan::EquationInline { .. });
            if separate && equation && previous {
                parent.text(" ")
            }
            match span {
                InlineSpan::Text { content, styles } => {
                    parent.push(styled(content, styles, preserve))
                }
                InlineSpan::CodeInline { content } => {
                    let mut code = Element::new("code");
                    text(&mut code, content, preserve);
                    parent.push(code)
                }
                InlineSpan::EquationInline { content } => self.equation(parent, content, false),
                InlineSpan::Hyperlink { url, content } => {
                    let mut target = self.anchors.link(url, None).unwrap_or_default();
                    self.spans(&mut target, content, preserve, false);
                    parent.push(target)
                }
            }
            previous = equation;
        }
    }
}
