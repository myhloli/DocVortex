//! 从阅读计划生成完整 XeLaTeX 文档，不执行命令、不加载宿主文件。
mod assets;
mod inline;
mod table;
mod visual;
pub use assets::{prepare_images, prepare_images_with_cache};

use crate::{
    LatexRenderOptions, RenderMode,
    fragments::{
        ListItemKind, parse_list_item_marker, reference_list_needs_bullets, strip_index_page_tail,
    },
    planner::{PlannedBlock, build_render_plan, document_title},
};
use docvortex_common::unicode::is_space;
use docvortex_schema::{
    Block, BlockType::*, MiddleJson, PAGE_AUXILIARY_BLOCK_TYPES, Result, inline_text,
};
use inline::{Anchors, escape};
use regex::Regex;
use std::sync::LazyLock;

struct Renderer {
    base: String,
    anchors: Anchors,
    verbatim_count: usize,
}
/// 应用公用跨页合并、标题和资源策略，生成单一源文件。
pub fn render_latex(middle: &MiddleJson, options: &LatexRenderOptions) -> Result<String> {
    let mut renderer = Renderer {
        base: assets::base_path(&options.asset_base_path)?,
        anchors: Anchors::new(middle),
        verbatim_count: 0,
    };
    let mut blocks = Vec::new();
    for item in build_render_plan(middle, RenderMode::Default, false)
        .into_iter()
        .flatten()
    {
        if item.removed || PAGE_AUXILIARY_BLOCK_TYPES.contains(&item.block.kind) {
            continue;
        }
        let text = renderer.planned(&item);
        if !text.trim_matches(is_space).is_empty() {
            blocks.push(text.trim_matches('\n').to_owned())
        }
    }
    let title = escape(
        &document_title(middle, options.document_title.as_deref()),
        false,
    );
    let mut out = include_str!("../../../../resources/latex/preamble.tex").to_owned();
    out.push_str(&format!(
        "\\hypersetup{{pdftitle={{{title}}}}}\n\\begin{{document}}\n"
    ));
    if !blocks.is_empty() {
        out.push('\n');
        out.push_str(&blocks.join("\n\n"));
        out.push_str("\n\n")
    }
    out.push_str("\\end{document}\n");
    Ok(out)
}
/// 空段不消耗竖直间距。
fn paragraph(content: &str) -> String {
    if content.trim_matches(is_space).is_empty() {
        String::new()
    } else {
        format!(r"{content}\par")
    }
}
/// 保留已经自带展示环境的公式，仅给裸公式添加无编号环境。
fn display(formula: &str) -> String {
    static ENV: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)^\\begin\s*\{((?:align|alignat|flalign|eqnarray|equation|gather|multline)\*?|displaymath)\}.*\\end\s*\{([^{}]+)\}$").unwrap()
    });
    if ENV.captures(formula).is_some_and(|m| m[1] == m[2]) {
        formula.into()
    } else {
        format!("\\begin{{equation*}}\n{formula}\n\\end{{equation*}}")
    }
}
impl Renderer {
    /// 空白书签不提前占用后续同名的可见目标。
    fn anchor(&mut self, block: &Block) -> String {
        if block.anchor.is_none() || inline_text(block.spans()).trim_matches(is_space).is_empty() {
            String::new()
        } else {
            self.anchors.emit(block)
        }
    }
    /// 渲染已合并的正文、标题、页脚注和独立对象。
    fn planned(&mut self, item: &PlannedBlock<'_>) -> String {
        let block = &item.block;
        let content = match block.kind {
            List | Index => return self.list(block),
            Equation => {
                let formula = block.text().unwrap_or_default().trim_matches(is_space);
                return if !formula.is_empty() {
                    display(formula)
                } else {
                    self.payload(block, "formula", true)
                };
            }
            Image | Table | Chart | Code => return self.visual(block),
            Text | RefText if !item.text_contents.is_empty() => self.anchors.spans(&item.joined()),
            _ => self.anchors.spans(block.spans()),
        };
        if content.trim_matches(is_space).is_empty() {
            return String::new();
        }
        let text = match block.kind {
            DocTitle | ParagraphTitle => {
                let command = match block.level {
                    Some(1) => "section",
                    Some(2) => "subsection",
                    Some(3) => "subsubsection",
                    Some(4) => "paragraph",
                    Some(5) => "subparagraph",
                    _ => "",
                };
                if command.is_empty() {
                    format!(r"\par\noindent{{\small\bfseries {content}}}\par")
                } else {
                    format!(r"\{command}*{{{content}}}")
                }
            }
            PageFootnote => format!(r"{{\footnotesize\color{{DocVortexGray}} {content}\par}}"),
            RefText => return paragraph(&content),
            _ => paragraph(&content),
        };
        let anchor = self.anchor(block);
        if anchor.is_empty() {
            text
        } else {
            format!("{anchor}\n{text}")
        }
    }
    /// 逐层判断有序、无序、混合编号和索引；子列表在首个叶子前时补空项。
    fn list(&self, block: &Block) -> String {
        use ListItemKind::*;
        let index = block.kind == Index;
        let refs = !index && reference_list_needs_bullets(block);
        let mut parsed = block
            .children()
            .iter()
            .map(|child| {
                (!index && child.kind != List).then(|| parse_list_item_marker(child.spans()))
            })
            .collect::<Vec<_>>();
        let leaves = block
            .children()
            .iter()
            .zip(&parsed)
            .filter_map(|(c, item)| {
                item.as_ref()
                    .filter(|_| !inline_text(c.spans()).trim_matches(is_space).is_empty())
            })
            .collect::<Vec<_>>();
        let uniform = leaves
            .first()
            .filter(|first| {
                leaves.iter().all(|it| {
                    it.kind == first.kind
                        && (it.kind != Ordered || it.ordered_style == first.ordered_style)
                })
            })
            .map(|item| item.kind);
        let env = if refs || index || matches!(uniform, Some(Unordered | None)) {
            "itemize"
        } else if uniform == Some(Ordered) {
            "enumerate"
        } else {
            "description"
        };
        let options = if env == "description" {
            "[style=nextline,leftmargin=3em,nosep]"
        } else {
            "[leftmargin=*,nosep]"
        };
        let mut lines = vec![format!(r"\begin{{{env}}}{options}")];
        for (child, item) in block.children().iter().zip(parsed.drain(..)) {
            if child.kind == block.kind {
                let nested = self.list(child);
                if !nested.is_empty() {
                    if lines.len() == 1 {
                        lines.push(r"\item[]".into())
                    }
                    lines.push(nested)
                }
            } else if index {
                let text = self.anchors.spans(&strip_index_page_tail(child.spans()));
                let text = text.trim_matches(is_space);
                if !text.is_empty() {
                    lines.push(format!(
                        r"\item {}",
                        self.anchors.link(child.anchor.as_deref(), text.into())
                    ))
                }
            } else if let Some(item) = item {
                let spans = if refs && item.kind != Unordered {
                    child.spans()
                } else {
                    &item.body
                };
                let mut text = self.anchors.spans(spans);
                if text.is_empty() {
                    text.push('~')
                }
                if env == "description" || env == "enumerate" && item.marker.is_some() {
                    let label = escape(item.marker.as_deref().unwrap_or_default(), false);
                    lines.push(format!(r"\item[{{{label}}}] {text}"))
                } else {
                    lines.push(format!(r"\item {text}"))
                }
            }
        }
        if lines.len() == 1 {
            return String::new();
        }
        lines.push(format!(r"\end{{{env}}}"));
        lines.join("\n")
    }
}
#[cfg(test)]
mod tests;
