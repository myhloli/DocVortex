//! 视觉块在源顺序内导出。图片、表格和源码各有独立的回退规则。
use super::{
    Renderer, assets,
    inline::{escape, escape_url, normalize_lines},
    paragraph,
};
use docvortex_common::{
    markup::{Markup, ROOT},
    unicode::is_space,
};
use docvortex_schema::{Block, BlockType::*};
use regex::Regex;
use std::sync::LazyLock;

static TABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<\s*table\b").unwrap());
/// 提取文字替代显示，保留块内明确的节点边界。
fn plain(html: &str) -> String {
    if html.is_empty() {
        String::new()
    } else {
        Markup::parse_explicit(html).text(ROOT, "\n", true)
    }
}
/// 空内容占位符使用不换行的说明文字。
fn placeholder(label: &str) -> String {
    format!(r"\DocVortexPlaceholder{{{}}}", escape(label, false))
}
/// 只根据可用引用判断是否存在候选载荷。
fn has_image(b: &Block) -> bool {
    [&b.image_path, &b.image_url, &b.image_base64]
        .into_iter()
        .any(|v| v.as_ref().is_some_and(|s| !s.is_empty()))
}
/// 过滤不可见分段并保留可见分段的原始首尾空白。
fn join(parts: Vec<String>) -> String {
    parts
        .into_iter()
        .filter(|s| !s.trim_matches(is_space).is_empty())
        .collect::<Vec<_>>()
        .join("\n\n")
}
impl Renderer {
    /// 生成不会超过正文宽度和目标高度的本地图片。
    fn local_image(&self, b: &Block) -> Option<String> {
        let path = assets::image_path(b.image_path.as_deref()?, &self.base)?;
        Some(format!(
            r"\noindent\includegraphics[width=\linewidth,height=.8\textheight,keepaspectratio]{{\detokenize{{{path}}}}}\par"
        ))
    }
    /// 表格和公式无任何载荷时展示类型，远程内容仅保留可点击链接。
    pub(super) fn payload(&self, b: &Block, alt: &str, typed: bool) -> String {
        if typed && !has_image(b) {
            return paragraph(&placeholder(&format!("{alt} unavailable")));
        }
        if let Some(image) = self.local_image(b) {
            return image;
        }
        let label = placeholder(&format!("image unavailable: {alt}"));
        if let Some(url) = b.image_url.as_deref().filter(|s| !s.is_empty()) {
            format!(r"\href{{{}}}{{{label}}}\par", escape_url(url))
        } else {
            paragraph(&label)
        }
    }
    /// 使用独立环境保护代码中原有的结束标记。
    fn verbatim(&mut self, source: &str) -> String {
        let content = normalize_lines(source);
        let env = loop {
            self.verbatim_count += 1;
            let env = format!("DocVortexVerbatim{}", self.verbatim_count);
            if !content.contains(&format!(r"\end{{{env}}}")) {
                break env;
            }
        };
        format!(
            "\\DefineVerbatimEnvironment{{{env}}}{{Verbatim}}{{breaklines=true,breakanywhere=true,fontsize=\\small}}\n\\begin{{{env}}}\n{content}\n\\end{{{env}}}"
        )
    }
    /// 结构化表格失败时优先选择已准备的本地原图，然后输出纯文本。
    fn table_body(&mut self, b: &Block) -> String {
        let original = b.text().unwrap_or_default();
        let content = original.trim_matches(is_space);
        if content.is_empty() {
            return self.payload(b, "table", true);
        }
        if !TABLE.is_match(content) {
            return self.verbatim(original);
        }
        if let Ok(table) = self.table(content) {
            return table;
        }
        if let Some(image) = self.local_image(b) {
            return image;
        }
        let fallback = plain(content);
        if fallback.is_empty() {
            placeholder("table unavailable")
        } else {
            self.verbatim(&fallback)
        }
    }
    /// 图表允许图像和数据表同时存在；无图时继续呈现其文字。
    fn chart_body(&self, b: &Block, alt: &str) -> String {
        let mut parts = vec![];
        let local = self.local_image(b);
        let has_local = local.is_some();
        if let Some(image) = local {
            parts.push(image)
        } else if has_image(b) {
            parts.push(self.payload(b, alt, false))
        }
        let content = b.text().unwrap_or_default().trim_matches(is_space);
        if TABLE.is_match(content) {
            parts.push(
                self.table(content)
                    .unwrap_or_else(|_| paragraph(&escape(&plain(content), true))),
            )
        } else if !content.is_empty() && !has_local {
            parts.push(paragraph(&escape(&plain(content), true)))
        } else if !has_image(b) && content.is_empty() {
            parts.push(placeholder("chart unavailable"))
        }
        join(parts)
    }
    /// 逐个写入主体和说明，保留多段注释与可见锚点。
    pub(super) fn visual(&mut self, b: &Block) -> String {
        let mut parts = vec![];
        for child in b.children() {
            let text = match child.kind {
                ImageBody => {
                    let alt = plain(child.text().unwrap_or_default());
                    self.payload(
                        child,
                        if alt.is_empty() {
                            b.sub_type.as_deref().unwrap_or("image")
                        } else {
                            &alt
                        },
                        false,
                    )
                }
                TableBody => self.table_body(child),
                ChartBody => self.chart_body(child, b.sub_type.as_deref().unwrap_or("chart")),
                CodeBody => self.verbatim(child.text().unwrap_or_default()),
                AlgorithmBody => format!(
                    "\\begin{{quote}}\n{{\\small\\ttfamily {}\\par}}\n\\end{{quote}}",
                    self.anchors.spans(child.spans())
                ),
                _ => {
                    let text = self.anchors.spans(child.spans());
                    if text.trim_matches(is_space).is_empty() {
                        continue;
                    }
                    let anchor = self.anchor(child);
                    if child.kind.as_str().ends_with("caption") {
                        format!(r"{{\small\itshape {anchor}{text}\par}}")
                    } else {
                        format!(r"{{\footnotesize\color{{DocVortexGray}} {anchor}{text}\par}}")
                    }
                }
            };
            parts.push(text)
        }
        join(parts)
    }
}
