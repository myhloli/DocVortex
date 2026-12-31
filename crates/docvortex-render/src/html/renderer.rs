//! HTML v1 正文与页面外壳。来源树随阅读计划移动，物理编号不由导出顺序推断。
use super::{
    inline::{Targets, math, spans},
    sanitizer::valid_text,
};
use crate::{
    HtmlRenderOptions, RenderMode,
    planner::{PlannedBlock, SourceNode, anchor_blocks, build_render_plan},
};
use docvortex_common::{
    assets::escape_html,
    markup::{Markup, ROOT},
    unicode::is_space,
};
use docvortex_schema::{
    Block, BlockType::*, MiddleJson, PAGE_AUXILIARY_BLOCK_TYPES, Result, compact_json, inline_text,
};
use regex::Regex;
use std::{collections::HashSet, fmt::Write, sync::LazyLock};

pub(super) struct Renderer<'a> {
    pub options: &'a HtmlRenderOptions,
    pub targets: Targets,
    anchors: HashSet<String>,
    traces: HashSet<String>,
}
/// 统一空白后以数字后缀解决 HTML 标识冲突，同名书签仍指向首个可见块。
fn anchor_ids(middle: &MiddleJson) -> Targets {
    static WS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s\x1c-\x1f]+").unwrap());
    let mut map = Targets::new();
    let mut used = HashSet::new();
    for block in anchor_blocks(middle) {
        let key = block.anchor.as_deref().unwrap().trim_matches(is_space);
        if map.contains_key(key) {
            continue;
        }
        let base = WS.replace_all(&valid_text(key), "-").into_owned();
        let mut id = base.clone();
        let mut suffix = 2;
        while !used.insert(id.clone()) {
            id = format!("{base}-{suffix}");
            suffix += 1
        }
        map.insert(key.into(), id);
    }
    map
}
/// 子块按原有顺序取得平行来源树，未启用映射时不分配来源对象。
pub(super) fn child_source(source: Option<&SourceNode>, i: usize) -> Option<&SourceNode> {
    source.and_then(|src| src.children.get(i))
}
impl Renderer<'_> {
    /// 按公开协议顺序编码块元数据。每组物理区域只在首次出现的元素上声明。
    pub(super) fn attrs(&mut self, b: &Block, source: Option<&SourceNode>) -> String {
        let mut out = format!(r#"data-block-type="{}""#, b.kind);
        if let Some(index) = b.index {
            write!(out, r#" data-block-index="{index}""#).unwrap()
        }
        if let Some(sub) = &b.sub_type {
            write!(out, r#" data-block-sub-type="{}""#, escape_html(sub, true)).unwrap()
        }
        if let Some(lang) = b.guess_lang.as_deref().filter(|s| !s.is_empty()) {
            write!(out, r#" data-guess-lang="{}""#, escape_html(lang, true)).unwrap()
        }
        if let Some(anchor) = b.anchor.as_deref().filter(|s| !s.is_empty()) {
            write!(
                out,
                r#" data-anchor="{}""#,
                escape_html(&valid_text(anchor), true)
            )
            .unwrap()
        }
        if let Some(level) = b.level {
            write!(out, r#" data-level="{level}""#).unwrap()
        }
        if let Some(source) = source
            && let Some(first) = source.refs.first()
        {
            let key = first.key();
            if self.traces.insert(key.clone()) {
                let value = compact_json(&source.refs).expect("finite coordinates");
                write!(
                    out,
                    r#" data-docvortex-trace-id="{key}" data-docvortex-sources="{}""#,
                    escape_html(&value, true)
                )
                .unwrap()
            }
        }
        out
    }
    /// 同一目标仅输出一个可跳转的 id，空块不抢占书签。
    pub(super) fn id(&mut self, b: &Block) -> String {
        if let Some(anchor) = b.anchor.as_deref().map(|s| s.trim_matches(is_space))
            && let Some(target) = self.targets.get(anchor)
            && !inline_text(b.spans()).trim_matches(is_space).is_empty()
            && self.anchors.insert(anchor.to_owned())
        {
            format!(r#" id="{}""#, escape_html(target, true))
        } else {
            String::new()
        }
    }
    /// 依据物理页与模式生成独立块容器，空块和被吸收的原块不产生空标记。
    fn block(&mut self, plan: &PlannedBlock<'_>) -> String {
        let b = &plan.block;
        if plan.removed
            || self.options.mode == RenderMode::Default
                && PAGE_AUXILIARY_BLOCK_TYPES.contains(&b.kind)
        {
            return String::new();
        }
        let source = plan.sources.as_ref();
        let content = match b.kind {
            Text | RefText | DocTitle | ParagraphTitle | PageFootnote | Header | Footer
            | PageNumber | AsideText => {
                let joined;
                let inline = if matches!(b.kind, Text | RefText) {
                    joined = plan.joined();
                    &joined[..]
                } else {
                    b.spans()
                };
                let text = spans(inline, Some(&self.targets), true, false);
                if text.is_empty() {
                    return String::new();
                }
                match b.kind {
                    Text => format!(r#"<p class="docvortex-text"{}>{text}</p>"#, self.id(b)),
                    RefText => format!(r#"<p class="docvortex-ref-text">{text}</p>"#),
                    DocTitle | ParagraphTitle => {
                        let original = b.level.unwrap_or(1);
                        let level = original.clamp(1, 6);
                        format!(
                            r#"<h{level} class="docvortex-heading docvortex-heading--{level}" data-heading-level="{original}"{}>{text}</h{level}>"#,
                            self.id(b)
                        )
                    }
                    PageFootnote => format!(
                        r#"<div class="docvortex-page-footnote" data-block-type="page_footnote"{}>{text}</div>"#,
                        self.id(b)
                    ),
                    _ => format!(
                        r#"<div class="docvortex-page-aux docvortex-page-aux--{}">{text}</div>"#,
                        b.kind.as_str().replace('_', "-")
                    ),
                }
            }
            Equation => {
                let formula = math(b.text().unwrap_or_default(), true);
                if formula.is_empty() {
                    self.image(b, "formula", "docvortex-equation-image")
                } else {
                    formula
                }
            }
            List | Index => self.list(b, source, true),
            Image | Chart | Table | Code => self.visual(b, source),
            _ => unreachable!("validated top-level block"),
        };
        if content.trim_matches(is_space).is_empty() {
            return String::new();
        }
        format!(
            "<div class=\"docvortex-block\" data-page-idx=\"{}\" {}>\n{content}\n</div>",
            plan.page_idx,
            self.attrs(b, source)
        )
    }
}
/// 仅对最终实际出现的公式、代码与流程图添加固定静态依赖声明。
fn standalone(article: &str, title: &str) -> String {
    let doc = Markup::parse_explicit(article);
    let mut flags = [false; 3];
    for id in doc.descendants(ROOT) {
        let node = &doc[id];
        flags[0] |= node.has_class("docvortex-math");
        flags[1] |= node.name == "code"
            && node
                .attr("class")
                .is_some_and(|s| s.split_whitespace().any(|c| c.starts_with("language-")))
            && !doc.text(id, "", false).is_empty();
        flags[2] |= node.has_class("docvortex-flowchart")
    }
    let styles = include_str!("../../../../resources/html/docvortex.min.css");
    let scripts = [
        include_str!("../../../../resources/html/mathjax.head.html"),
        include_str!("../../../../resources/html/prism.head.html"),
        include_str!("../../../../resources/html/mermaid.head.html"),
    ];
    let head = scripts
        .into_iter()
        .zip(flags)
        .filter_map(|(s, use_it)| use_it.then_some(s))
        .collect::<Vec<_>>()
        .join("\n");
    let title = escape_html(&valid_text(title), false);
    format!(
        "<!doctype html>\n<html lang=\"und\">\n<head>\n<meta charset=\"utf-8\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1.0\">\n<title>{title}</title>\n<style>{styles}</style>\n{head}\n</head>\n<body class=\"docvortex-html-body\">\n{article}\n</body>\n</html>"
    )
}
/// 默认模式输出连续正文。完整模式在空页也保留实际页号和页面分隔线。
pub fn render_html(middle: &MiddleJson, options: &HtmlRenderOptions) -> Result<String> {
    let mut writer = Renderer {
        options,
        targets: anchor_ids(middle),
        anchors: HashSet::new(),
        traces: HashSet::new(),
    };
    let mut sections = vec![];
    let full = options.mode == RenderMode::Full;
    for (page, source) in build_render_plan(middle, options.mode, options.include_source_map)
        .iter()
        .zip(&middle.pages)
    {
        let body = page
            .iter()
            .map(|p| writer.block(p))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        if full {
            sections.push(format!(
                "<section class=\"docvortex-page\" data-page-idx=\"{}\">\n{body}\n</section>",
                source.page_idx
            ))
        } else if !body.is_empty() {
            sections.push(body)
        }
    }
    let mode = if full { "full" } else { "default" };
    let body = sections.join(if full {
        "\n<hr class=\"docvortex-page-break\" aria-hidden=\"true\">\n"
    } else {
        "\n"
    });
    let article = format!(
        "<article class=\"docvortex-document docvortex-document--{mode}\" data-docvortex-html-version=\"1\" data-render-mode=\"{mode}\">\n{body}\n</article>"
    );
    Ok(if options.standalone {
        standalone(
            &article,
            &crate::planner::document_title(middle, options.document_title.as_deref()),
        )
    } else {
        article
    })
}
