//! 图片来源、相对路径前缀和 Markdown 目标编码。
use docvortex_schema::Block;
use regex::Regex;
use std::{fmt::Write, sync::LazyLock};

/// 只对相对素材拼接根地址，清除连接处的重复斜杠。
pub fn join_asset_base_url(base: &str, path: &str) -> String {
    if base.is_empty() {
        path.to_string()
    } else {
        format!(
            "{}/{}",
            base.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }
}
/// 图片优先使用物化路径，依次回落到内联数据和受限 URL。
pub fn resolve_image_source(block: &Block, base: &str) -> Option<String> {
    block
        .image_path
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(|p| join_asset_base_url(base, p))
        .or_else(|| block.image_base64.clone().filter(|s| !s.is_empty()))
        .or_else(|| block.image_url.clone().filter(|s| !s.is_empty()))
}
/// 逐字节转义不在白名单内的 UTF-8 路径字符，不二次编码已有转义。
pub(crate) fn quote(source: &str, safe: &[u8]) -> String {
    let mut out = String::with_capacity(source.len());
    for c in source.bytes() {
        if c.is_ascii_alphanumeric() || b"-._~".contains(&c) || safe.contains(&c) {
            out.push(c as char)
        } else {
            write!(out, "%{c:02X}").unwrap()
        }
    }
    out
}
/// data URI 维持原样，其他地址转义括号、空格、Unicode 和方括号。
pub fn normalize_image_source(source: &str) -> String {
    if source.starts_with("data:") {
        source.into()
    } else {
        quote(source, b"/:#?&=%@+,;!$'*")
    }
}
/// 为非空图片目标构造转义后的 Markdown 引用。
pub fn build_markdown_image(source: &str, alt: &str) -> String {
    if source.is_empty() {
        return String::new();
    }
    let label = alt.replace('[', r"\[").replace(']', r"\]");
    format!("![{label}]({})", normalize_image_source(source))
}
/// 只改写 HTML 片段中带引号的相对 src，不改变引号及其它标记。
pub(crate) fn prefix_html_image_sources(markup: &str, base: &str) -> String {
    if base.is_empty() || markup.is_empty() {
        return markup.into();
    }
    static SRC: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?is)\bsrc\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
    let mut out = String::new();
    let mut cursor = 0;
    for caps in SRC.captures_iter(markup) {
        let src = caps.get(1).or_else(|| caps.get(2)).unwrap();
        let s = src.as_str().trim().to_ascii_lowercase();
        if ["data:", "http://", "https://", "/", "#"]
            .iter()
            .any(|p| s.starts_with(p))
        {
            continue;
        }
        out.push_str(&markup[cursor..src.start()]);
        out.push_str(&join_asset_base_url(base, src.as_str()));
        cursor = src.end()
    }
    out.push_str(&markup[cursor..]);
    out
}
