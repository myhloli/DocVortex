//! 图表附带的 GFM 表格，沿用来源的列数和单元格对齐方式。
use super::autolink::linkify;
use docvortex_common::{content::text::split_lines, unicode::is_space};
use regex::{Captures, Regex};
use std::{fmt::Write, sync::LazyLock};

/// 区分单元格内的转义竖线和结构性分隔符。
fn separators(line: &str) -> impl Iterator<Item = usize> + '_ {
    line.match_indices('|')
        .filter_map(|(i, _)| (!line[..i].ends_with('\\')).then_some(i))
}
/// 去掉可选的两侧边界，行内转义保留到输出环节。
fn row(s: &str) -> Vec<&str> {
    let s = s.strip_prefix('|').unwrap_or(s);
    let s = if s.ends_with("\\|") {
        s
    } else {
        s.strip_suffix('|').unwrap_or(s)
    };
    let mut out = vec![];
    let mut start = 0;
    for i in separators(s) {
        out.push(s[start..i].trim_matches(is_space));
        start = i + 1;
    }
    out.push(s[start..].trim_matches(is_space));
    out
}
/// 无表格结构返回空选项，识别到表头但实际列数不一致时回退为原文。
pub(super) fn chart_table(text: &str) -> Option<String> {
    static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^:?-{3,}:?$").unwrap());
    static PIPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\\+)\|").unwrap());
    let mut lines = split_lines(text)
        .map(|line| line.trim_matches(is_space))
        .filter(|s| !s.is_empty());
    let header = lines.next()?;
    let rules = lines.next()?;
    separators(header).next()?;
    separators(rules).next()?;
    let rules = row(rules);
    if !rules.iter().all(|s| MARK.is_match(s)) {
        return None;
    }
    let alignment: Vec<_> = rules
        .iter()
        .map(|v| match (v.starts_with(':'), v.ends_with(':')) {
            (true, true) => r#" class="docvortex-align-center""#,
            (true, false) => r#" class="docvortex-align-left""#,
            (false, true) => r#" class="docvortex-align-right""#,
            _ => "",
        })
        .collect();
    let mut out = r#"<table class="docvortex-chart-table"><thead>"#.to_string();
    for (i, line) in std::iter::once(header).chain(lines).enumerate() {
        let cells = row(line);
        if cells.len() != alignment.len() {
            return Some(super::visual::raw(text));
        }
        let tag = if i == 0 { "th" } else { "td" };
        out.push_str("<tr>");
        for (cell, class) in cells.iter().zip(&alignment) {
            let text = PIPE.replace_all(cell, |c: &Captures| {
                format!("{}|", "\\".repeat((c[1].len() - 1) / 2))
            });
            write!(out, "<{tag}{class}>{}</{tag}>", linkify(&text, false)).unwrap();
        }
        out.push_str("</tr>");
        if i == 0 {
            out.push_str("</thead><tbody>")
        }
    }
    out.push_str("</tbody></table>");
    Some(out)
}
