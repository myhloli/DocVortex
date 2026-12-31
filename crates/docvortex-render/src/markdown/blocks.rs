//! 按分页计划输出 Markdown，书签首次出现时占用，图表的语义正文可由结构化导出复用。
use super::{assets::build_markdown_image, inline::*, table::*};
use crate::{
    LatexDelimitersConfig, MarkdownRenderOptions, RenderMode,
    fragments::{
        has_markdown_unordered_marker, reference_list_needs_bullets, resolve_image_source,
        strip_index_page_tail,
    },
    planner::{PlannedBlock, anchor_blocks, build_render_plan},
};
use docvortex_common::{assets::escape_html, unicode::is_space};
use docvortex_schema::{
    Block, BlockType::*, InlineSpan, MiddleJson, PAGE_AUXILIARY_BLOCK_TYPES, Result, inline_text,
    invalid,
};
use std::collections::HashSet;

/// 同一文档只解析一次锚点集合。完整模式保留空页和页间分隔符。
pub fn render_markdown(middle: &MiddleJson, options: &MarkdownRenderOptions<'_>) -> Result<String> {
    let targets = anchor_blocks(middle)
        .filter_map(|b| b.anchor.as_deref())
        .map(|s| s.trim_matches(is_space))
        .collect();
    let mut writer = Writer {
        options,
        targets: Some(targets),
        emitted: HashSet::new(),
    };
    let full = options.mode == RenderMode::Full;
    let mut pages = vec![];
    for page in build_render_plan(middle, options.mode, false) {
        let mut blocks = vec![];
        for planned in page {
            if planned.removed
                || (!full && PAGE_AUXILIARY_BLOCK_TYPES.contains(&planned.block.kind))
            {
                continue;
            }
            let text = writer.block(&planned.block, Some(&planned))?;
            if !text.trim_matches(is_space).is_empty() {
                blocks.push(text.trim_matches('\n').to_owned())
            }
        }
        if full || !blocks.is_empty() {
            pages.push(blocks.join("\n\n"))
        }
    }
    Ok(pages.join(if full { "\n\n---\n\n" } else { "\n\n" }))
}
/// 单块输出不按全局目标过滤目录引用，用于独立语义块的导出。
pub fn render_single_block(block: &Block, options: &MarkdownRenderOptions<'_>) -> Result<String> {
    Writer {
        options,
        targets: None,
        emitted: HashSet::new(),
    }
    .block(block, None)
}

struct Writer<'a> {
    options: &'a MarkdownRenderOptions<'a>,
    targets: Option<HashSet<&'a str>>,
    emitted: HashSet<String>,
}
impl Writer<'_> {
    /// 空块不占用同名锚点。返回可直接写入属性的安全文本。
    fn claim(&mut self, b: &Block) -> Option<String> {
        let anchor = b.anchor.as_deref()?.trim_matches(is_space);
        if anchor.is_empty()
            || inline_text(b.spans()).trim_matches(is_space).is_empty()
            || !self.emitted.insert(anchor.to_owned())
        {
            None
        } else {
            Some(escape_html(anchor, true))
        }
    }
    /// 给可见正文、标题或视觉说明添加一次独立书签。
    fn prepend(&mut self, b: &Block, s: String) -> String {
        if !s.trim_matches(is_space).is_empty()
            && let Some(anchor) = self.claim(b)
        {
            format!("<a id=\"{anchor}\"></a>\n{s}")
        } else {
            s
        }
    }
    /// 有自定义图片回调时将父块交给宿主，否则使用主体载荷。
    fn picture(&self, b: &Block, body: &Block) -> Result<String> {
        if let Some(callback) = self.options.image_renderer {
            return callback(b);
        }
        Ok(resolve_image_source(body, &self.options.asset_base_url)
            .map(|src| build_markdown_image(&src, ""))
            .unwrap_or_default())
    }
    /// 保持说明和主体在原内容中的先后顺序。
    fn visual(&mut self, b: &Block) -> Result<String> {
        let d = &self.options.latex_delimiters;
        let mut parts = vec![];
        for child in b.children() {
            let part = if child.kind.is_body() {
                let content = visual_content(b, child, self.options, false);
                if b.kind == Code || b.kind == Table && !content.is_empty() {
                    content
                } else {
                    let image = self.picture(b, child)?;
                    if content.is_empty() {
                        image
                    } else if b.kind == Chart && image.is_empty() {
                        content
                    } else {
                        let summary = b.sub_type.as_deref().filter(|v| !v.is_empty()).unwrap_or(
                            if b.kind == Chart {
                                "chart content"
                            } else {
                                "image content"
                            },
                        );
                        let summary = escape_html(summary, false);
                        let body = content.trim_matches(is_space);
                        let details = format!(
                            "<details>\n<summary>{summary}</summary>\n\n{body}\n</details>"
                        );
                        if image.is_empty() {
                            details
                        } else {
                            format!("{image}\n\n{details}")
                        }
                    }
                }
            } else {
                if self.targets.is_some() {
                    self.prepend(child, annotation(child, d))
                } else {
                    annotation(child, d)
                }
            };
            if !part.trim_matches(is_space).is_empty() {
                parts.push(part.trim_matches('\n').to_owned())
            }
        }
        Ok(parts.join("\n\n"))
    }
    /// 页脚注在完整和默认模式中都保留，单行 HTML 通过显式换行承载多段内容。
    fn footnote(&mut self, b: &Block) -> String {
        let text = plain(b, &self.options.latex_delimiters);
        if text.trim_matches(is_space).is_empty() {
            return String::new();
        }
        let lines = text.replace("\r\n", "\n").replace(['\r', '\n'], "<br>");
        let id = self
            .claim(b)
            .map(|a| format!("id=\"{a}\" "))
            .unwrap_or_default();
        format!(
            r#"<small><span {id}class="docvortex-page-footnote" data-block-type="page_footnote" style="color:#6b7280">{lines}</span></small>"#
        )
    }
    /// 目录叶子移除页码，普通条目保留源编号，参考文献按需要补无序标记。
    fn list(&self, b: &Block, depth: usize) -> String {
        let indent = "    ".repeat(depth);
        let references = b.kind == List && reference_list_needs_bullets(b);
        let d = &self.options.latex_delimiters;
        let mut lines = vec![];
        for child in b.children() {
            if child.kind == b.kind {
                let nested = self.list(child, depth + 1);
                if !nested.is_empty() {
                    lines.extend(split_lines(&nested).map(str::to_owned))
                }
            } else if b.kind == Index {
                let rendered = render_inline_content(&strip_index_page_tail(child.spans()), d);
                let label = rendered.trim_matches(is_space);
                if label.is_empty() {
                    continue;
                }
                let anchor = child
                    .anchor
                    .as_deref()
                    .unwrap_or_default()
                    .trim_matches(is_space);
                let linked = if !anchor.is_empty()
                    && self.targets.as_ref().is_none_or(|t| t.contains(anchor))
                {
                    render_internal_link(label, anchor)
                } else {
                    label.into()
                };
                lines.push(format!("{indent}- {linked}"));
            } else {
                let item = annotation(child, d);
                if item.is_empty() {
                    continue;
                }
                let bullet = references && !has_markdown_unordered_marker(child.spans());
                for (i, line) in split_lines(&item).enumerate() {
                    let prefix = if !bullet {
                        ""
                    } else if i == 0 {
                        "- "
                    } else {
                        "  "
                    };
                    lines.push(format!("{indent}{prefix}{line}"))
                }
            }
        }
        lines.join("\n")
    }
    /// 按顶层语义类型分派，只有跨块正文读取合并计划。
    fn block(&mut self, b: &Block, planned: Option<&PlannedBlock<'_>>) -> Result<String> {
        let d = &self.options.latex_delimiters;
        Ok(match b.kind {
            Text | RefText => {
                let text = if let Some(p) = planned {
                    render_inline_content(&p.joined(), d)
                } else {
                    render_inline_content(b.spans(), d)
                };
                if b.kind == RefText {
                    escape_rule(&text)
                } else {
                    self.prepend(b, escape_rule(&escape_prefix(&text)))
                }
            }
            DocTitle | ParagraphTitle => {
                let marks = "#".repeat(b.level.unwrap_or(1).clamp(1, 6) as usize);
                self.prepend(
                    b,
                    format!("{marks} {}", render_inline_content(b.spans(), d)),
                )
            }
            PageFootnote => self.footnote(b),
            Header | Footer | AsideText | PageNumber => plain(b, d),
            Equation => {
                let latex = b.text().unwrap_or_default().trim_matches(is_space);
                if latex.is_empty() {
                    self.picture(b, b)?
                } else {
                    d.display.wrap(&format!("\n{latex}\n"))
                }
            }
            Index | List => self.list(b, 0),
            Image | Chart | Table | Code => self.visual(b)?,
            _ => return Err(invalid(format!("Unsupported PageBlock type: {}", b.kind))),
        })
    }
}

/// 正文需要同时转义标题前缀和单独的分隔符。
pub(crate) fn plain(b: &Block, d: &LatexDelimitersConfig) -> String {
    escape_rule(&escape_prefix(&render_inline_content(b.spans(), d)))
}
/// 图注和参考文献只转义单独的分隔符。
pub(crate) fn annotation(b: &Block, d: &LatexDelimitersConfig) -> String {
    escape_rule(&render_inline_content(b.spans(), d))
}
/// 选择围栏语言，缺失和非法名称按纯文本处理。
pub(crate) fn code_language(b: &Block) -> &str {
    b.guess_lang
        .as_deref()
        .map(|s| s.trim_matches(is_space))
        .filter(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_.+#-".contains(&c))
        })
        .unwrap_or("txt")
}
/// 保持代码末尾换行，同时使围栏长于正文的任何反引号串。
fn fenced(s: &str, lang: &str) -> String {
    let f = fence(s, 3);
    let end = if s.ends_with('\n') { "" } else { "\n" };
    format!("{f}{lang}\n{s}{end}{f}")
}
/// 算法连续公式间保留空格，可选 HTML 容器以保留缩进。
fn algorithm(b: &Block, d: &LatexDelimitersConfig, html: bool) -> String {
    let mut body = String::new();
    let mut previous = false;
    for span in b.spans() {
        let eq = matches!(span, InlineSpan::EquationInline { .. });
        if previous && eq {
            body.push(' ')
        }
        body.push_str(&render(std::slice::from_ref(span), d, html));
        previous = eq
    }
    if !html {
        return body;
    }
    if body.trim_matches(is_space).is_empty() {
        return String::new();
    }
    format!(
        "<div class=\"docvortex-algorithm\" style=\"white-space: pre-wrap; font-family:monospace;\">\n{body}\n</div>"
    )
}
/// 生成视觉块的语义正文，结构化导出不嵌入图片回退及算法容器。
pub(crate) fn visual_content(
    b: &Block,
    child: &Block,
    options: &MarkdownRenderOptions<'_>,
    semantic: bool,
) -> String {
    let d = &options.latex_delimiters;
    let base = &options.asset_base_url;
    let raw = child.text().unwrap_or_default();
    if child.kind == CodeBody {
        return fenced(raw, code_language(b));
    }
    if child.kind == AlgorithmBody {
        return algorithm(child, d, !semantic);
    }
    let stripped;
    let text = if options.image_renderer.is_some() {
        stripped = strip_embedded_images(raw);
        stripped.as_str()
    } else {
        raw
    };
    let content = if b.kind == Table {
        text
    } else {
        text.trim_matches(is_space)
    };
    if content.is_empty() {
        return String::new();
    }
    if matches!(b.kind, Table | Chart)
        && let Some(table) = render_html_table(content, base, d)
    {
        return table;
    }
    if b.kind == Table {
        return fenced(content, "");
    }
    format_embedded_html(content, base, d)
}

use docvortex_common::content::text::split_lines;
