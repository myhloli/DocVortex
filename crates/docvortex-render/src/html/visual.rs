//! 图片、表格、图表、算法和代码的主体与说明。
use super::{
    autolink::linkify,
    inline::{escaped_breaks, math, spans},
    renderer::{Renderer, child_source},
    sanitize_image_source,
    sanitizer::{is_supported_html_markup, sanitize_html_fragment, valid_text},
    table::chart_table,
};
use crate::planner::SourceNode;
use docvortex_common::{
    assets::escape_html,
    markup::{Markup, ROOT},
    unicode::is_space,
};
use docvortex_schema::{Block, BlockType::*};
use regex::Regex;
use std::{fmt::Write, sync::LazyLock};

/// 当结构不可用且没有图片时，按原样显示转义后的文本。
pub(super) fn raw(content: &str) -> String {
    format!(
        r#"<pre class="docvortex-raw-fallback">{}</pre>"#,
        escape_html(&valid_text(content), false)
    )
}
/// 对可见正文使用折叠详情，摘要文本不解释 HTML。
fn details(content: &str, summary: &str) -> String {
    format!(
        r#"<details class="docvortex-details"><summary>{}</summary>{content}</details>"#,
        escape_html(&valid_text(summary), false)
    )
}
/// 只接受完整围栏内的流程图声明，不执行指令、前置元数据和超长文本。
fn flowchart_source(content: &str) -> Option<String> {
    static OPEN: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(\x60{3,})[ \t]*mermaid[ \t]*$").unwrap());
    static HEADER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:graph|flowchart)\s+(?:TB|TD|BT|RL|LR)\b").unwrap());
    let normalized = valid_text(content)
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    let (first, rest) = normalized.trim_matches(is_space).split_once('\n')?;
    let (source, last) = rest.rsplit_once('\n')?;
    let fence = OPEN.captures(first)?.get(1)?.len();
    let last = last.trim_end_matches([' ', '\t']);
    if last.len() < fence || !last.bytes().all(|b| b == 96) {
        return None;
    }
    let source = source.trim_matches('\n');
    if source.is_empty()
        || source.chars().count() > 50_000
        || source.trim_start_matches(is_space).starts_with("---")
        || source.contains("%%{")
    {
        return None;
    }
    let header = source
        .lines()
        .map(|s| s.trim_matches(is_space))
        .find(|s| !s.is_empty() && !s.starts_with("%%"))?;
    HEADER.is_match(header).then(|| source.into())
}
/// 限制语法高亮组件的标识，别名与原版 Prism 注入规则一致。
fn prism(language: &str) -> Option<String> {
    let name = language.trim_matches(is_space).to_lowercase();
    let value = match name.as_str() {
        "c#" => "csharp",
        "c++" => "cpp",
        "html" | "xml" => "markup",
        "js" => "javascript",
        "py" => "python",
        "sh" | "shell" => "bash",
        "ts" => "typescript",
        "yml" => "yaml",
        "none" | "text" | "txt" | "prototype" | "constructor" => return None,
        other => other,
    }
    .replace('_', "-");
    (value.len() <= 32
        && value.as_bytes().first()?.is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-'))
    .then_some(value)
}
/// 将清洗后的 eq 节点转成 HTML 公式元素，使用同一序列化器规范属性排序和引号。
fn replace_equations(sanitized: &str) -> String {
    let mut doc = Markup::parse_explicit(sanitized);
    let equations = doc
        .descendants(ROOT)
        .filter(|&n| doc[n].name == "eq")
        .collect::<Vec<_>>();
    for id in equations {
        let html = math(&doc.text(id, "", false), false);
        if html.is_empty() {
            doc.detach(id);
            continue;
        }
        let rendered = Markup::parse_explicit(&html);
        let node = rendered[ROOT].children[0];
        doc[id].name = rendered[node].name.clone();
        doc[id].attrs = rendered[node].attrs.clone();
        doc.set_text(id, rendered.text(node, "", false));
    }
    doc.html(ROOT)
}
/// 要求存在实际单元格，只有表格容器时仍尝试图片或原文。
fn usable_table(text: &str) -> bool {
    let doc = Markup::parse_explicit(text);
    doc.descendants(ROOT).any(|n| {
        matches!(doc[n].name.as_str(), "td" | "th")
            && doc.ancestors(n).any(|a| doc[a].name == "table")
    })
}
impl Renderer<'_> {
    /// 在明确标记的内容上应用清洗和公式转换，普通文本按指定策略生成链接。
    fn embedded(&self, content: &str, links: bool) -> String {
        let trimmed = content.trim_matches(is_space);
        if trimmed.is_empty() {
            return String::new();
        }
        if !is_supported_html_markup(trimmed) {
            return if links {
                linkify(content, false)
            } else {
                escaped_breaks(content, false)
            };
        }
        replace_equations(&sanitize_html_fragment(
            trimmed,
            &self.options.asset_base_url,
        ))
    }
    /// 按路径、内联数据和外部地址的优先次序取图，来源无效时不输出图片。
    pub(super) fn image(&self, b: &Block, alt: &str, class: &str) -> String {
        let src = if let Some(path) = b.image_path.as_deref().filter(|s| !s.is_empty()) {
            sanitize_image_source(path, &self.options.asset_base_url)
        } else {
            b.image_base64
                .as_deref()
                .filter(|s| !s.is_empty())
                .or(b.image_url.as_deref())
                .and_then(|s| sanitize_image_source(s, ""))
        };
        let Some(src) = src else { return String::new() };
        format!(
            r#"<img class="{class}" src="{}" alt="{}">"#,
            escape_html(&src, true),
            escape_html(&valid_text(alt), true)
        )
    }
    /// 用折叠容器承载流程图和源码，无预览图时展开并显示源码。
    fn flowchart(&self, b: &Block, source: &str) -> String {
        let image = self.image(b, "flowchart", "docvortex-image");
        let (open, hidden) = if image.is_empty() {
            (" open", "")
        } else {
            ("", " hidden")
        };
        let escaped = escape_html(&valid_text(source), false);
        format!(
            r#"{image}<details class="docvortex-details docvortex-flowchart-details"{open}><summary>flowchart</summary><div class="docvortex-flowchart" data-mermaid-state="pending"><div class="docvortex-flowchart-canvas" role="img" aria-label="flowchart"></div></div><pre class="docvortex-flowchart-source"{hidden}><code>{escaped}</code></pre></details>"#
        )
    }
    /// 表格优先显示结构化内容，纯投影文本保留间距，结构失效时才退回图片。
    fn table(&self, b: &Block) -> String {
        let normalized = valid_text(b.text().unwrap_or_default());
        let content = normalized.trim_matches(is_space);
        if !content.is_empty() {
            if Markup::parse_explicit(content)
                .find(ROOT, "table")
                .is_none()
            {
                return format!(
                    r#"<pre class="docvortex-table-text">{}</pre>"#,
                    escape_html(&normalized, false)
                );
            }
            let body = self.embedded(content, true);
            if !body.is_empty() && usable_table(&body) {
                return body;
            }
        }
        let image = self.image(b, "table", "docvortex-table-image");
        if image.is_empty() && !content.is_empty() {
            raw(content)
        } else {
            image
        }
    }
    /// 图片和图表分别选择替代文本，有图时将识别内容放入可展开的详情。
    fn media(&self, parent: &Block, b: &Block) -> String {
        let sub = parent.sub_type.as_deref().filter(|s| !s.is_empty());
        let text = b.text().unwrap_or_default();
        let normalized = text.trim_matches(is_space);
        let chart = b.kind == ChartBody;
        let flow = sub == Some("flowchart");
        if !chart
            && flow
            && let Some(source) = flowchart_source(text)
        {
            return self.flowchart(b, &source);
        }
        let content = if chart && !is_supported_html_markup(normalized) && !normalized.is_empty() {
            chart_table(text).unwrap_or_else(|| linkify(text, false))
        } else {
            self.embedded(text, chart || !flow)
        };
        let image = if chart {
            self.image(b, sub.unwrap_or("chart"), "docvortex-chart-image")
        } else {
            let plain = if is_supported_html_markup(text) {
                Markup::parse_explicit(text).text(ROOT, " ", true)
            } else {
                normalized.into()
            };
            let alt = if plain.is_empty() {
                sub.unwrap_or("image")
            } else {
                &plain
            };
            self.image(b, alt, "docvortex-image")
        };
        if content.is_empty() {
            image
        } else if image.is_empty() {
            content
        } else {
            image
                + &details(
                    &content,
                    sub.unwrap_or(if chart {
                        "chart content"
                    } else {
                        "image content"
                    }),
                )
        }
    }
    /// 普通代码保持原始换行。算法采用行内语义并禁止二次自动链接。
    fn code(&self, parent: &Block, b: &Block) -> String {
        if b.kind == AlgorithmBody {
            let text = spans(b.spans(), Some(&self.targets), false, true);
            return if text.is_empty() {
                text
            } else {
                format!(r#"<div class="docvortex-algorithm">{text}</div>"#)
            };
        }
        let text = b.text().unwrap_or_default();
        let escaped = escape_html(&valid_text(text), false);
        if !text.is_empty()
            && let Some(language) = parent.guess_lang.as_deref().and_then(prism)
        {
            format!(
                r#"<pre class="docvortex-code language-{language}"><code class="language-{language}">{escaped}</code></pre>"#
            )
        } else {
            format!(r#"<pre class="docvortex-code"><code>{escaped}</code></pre>"#)
        }
    }
    /// 视觉父块的主体和说明都有各自的身份，不能共用父节点的来源引用。
    pub(super) fn visual(&mut self, b: &Block, source: Option<&SourceNode>) -> String {
        let kind = b.kind.as_str();
        let mut body = String::new();
        for (i, child) in b.children().iter().enumerate() {
            let location = child_source(source, i);
            if child.kind.is_body() {
                let html = match child.kind {
                    ImageBody | ChartBody => self.media(b, child),
                    TableBody => self.table(child),
                    CodeBody | AlgorithmBody => self.code(b, child),
                    _ => unreachable!(),
                };
                let attrs = self.attrs(child, location);
                write!(body,r#"<div class="docvortex-visual-body docvortex-visual-body--{kind}" {attrs}>{html}</div>"#).unwrap()
            } else {
                let text = spans(child.spans(), Some(&self.targets), true, false);
                if text.is_empty() {
                    continue;
                }
                let name = child.kind.as_str().replace('_', "-");
                let role = if name.ends_with("caption") {
                    "docvortex-caption"
                } else {
                    "docvortex-footnote"
                };
                let attrs = self.attrs(child, location);
                let id = self.id(child);
                write!(
                    body,
                    r#"<p class="{role} {role}--{name}" {attrs}{id}>{text}</p>"#
                )
                .unwrap()
            }
        }
        if body.is_empty() {
            return body;
        }
        format!(r#"<figure class="docvortex-figure docvortex-figure--{kind}">{body}</figure>"#)
    }
}
