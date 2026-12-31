//! Office 富文本共用的样式、空白、链接和表内 HTML 处理。
use docvortex_common::{
    assets::escape_html,
    content::spans::{append_hyperlink_span, append_text_span},
    unicode::is_space,
};
use docvortex_schema::{InlineStyle as S, LinkPolicy, sanitize_hyperlink_target};
use serde_json::Value;

/// 过滤无效外链，内部目标仍允许相对路径或文档锚点。
pub fn target(url: &str) -> Option<&str> {
    sanitize_hyperlink_target(url, LinkPolicy::INLINE)
}
/// ODF、RTF 使用一般文档的外链白名单，内部保留锚点和相对链接。
pub fn document_target(url: &str) -> Option<&str> {
    sanitize_hyperlink_target(
        url,
        LinkPolicy {
            allow_relative: true,
            allow_fragment: true,
            ..Default::default()
        },
    )
}

#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    pub text: String,
    pub styles: Vec<S>,
    pub link: Option<String>,
}
/// 下划线、着重与删除线的空格有可见外观。
pub fn visible(styles: &[S]) -> bool {
    styles
        .iter()
        .any(|s| matches!(s, S::Underline | S::Emphasis | S::Strikethrough))
}
impl Segment {
    /// 按标准样式顺序创建一个可选超链接片段。
    pub fn new(text: impl Into<String>, mut styles: Vec<S>, link: Option<&str>) -> Self {
        styles.sort_unstable();
        styles.dedup();
        Self {
            text: text.into(),
            styles,
            link: link.and_then(target).map(str::to_owned),
        }
    }
    /// 根据是否保留纯空白样式修正显示信息。
    pub fn normalize_blank(&mut self, words: bool, preserve: bool) {
        if !self.text.trim_matches(is_space).is_empty() {
            return;
        }
        self.styles.retain(|&s| {
            !(words && s == S::Underline || !preserve && matches!(s, S::Bold | S::Italic))
        });
        if !(visible(&self.styles)
            || preserve && self.styles.iter().any(|s| matches!(s, S::Bold | S::Italic)))
        {
            self.styles.clear()
        }
    }
    /// 以静态顺序包裹富文本标签，并将链接放在最外层。
    pub fn html(&self) -> String {
        if self.text.is_empty() {
            return String::new();
        }
        let mut value = escape_html(&newline(&self.text), false);
        for (style, tag) in [
            (S::Superscript, "sup"),
            (S::Subscript, "sub"),
            (S::Underline, "u"),
            (S::Bold, "strong"),
            (S::Italic, "em"),
            (S::Strikethrough, "s"),
        ] {
            if self.styles.contains(&style)
                && !(style == S::Subscript && self.styles.contains(&S::Superscript))
            {
                value = format!("<{tag}>{value}</{tag}>")
            }
        }
        if let Some(link) = self.link.as_deref().and_then(target) {
            value = format!("<a href=\"{}\">{value}</a>", escape_html(link, true))
        }
        value
    }
}
/// Office 多种换行方式在正文中使用同一个换行符。
pub fn newline(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}
/// 仅在没有可见样式的边缘去除空白，不影响跨样式区间的分隔符。
pub fn trim_edges(parts: &mut Vec<Segment>) {
    for p in parts.iter_mut() {
        if visible(&p.styles) {
            break;
        }
        let n = p.text.len() - p.text.trim_start_matches(is_space).len();
        p.text.drain(..n);
        if !p.text.is_empty() {
            break;
        }
    }
    for p in parts.iter_mut().rev() {
        if visible(&p.styles) {
            break;
        }
        p.text.truncate(p.text.trim_end_matches(is_space).len());
        if !p.text.is_empty() {
            break;
        }
    }
    parts.retain(|p| !p.text.is_empty());
}
/// 相邻同目标链接汇聚为一个超链接节点，各自文本样式保持原样。
pub fn spans(mut parts: Vec<Segment>, trim: bool) -> Vec<Value> {
    parts.retain(|s| !s.text.is_empty());
    if trim {
        trim_edges(&mut parts)
    }
    let mut out = vec![];
    let mut i = 0;
    while let Some(p) = parts.get(i) {
        if let Some(url) = p.link.as_deref().and_then(target) {
            let mut inner = vec![];
            while let Some(next) = parts
                .get(i)
                .filter(|v| v.link.as_deref().and_then(target) == Some(url))
            {
                append_text_span(&mut inner, &next.text, &next.styles);
                i += 1
            }
            // Office 先按强类型节点归一化。链接子节点保留空样式数组，顶层文本仍按稀疏协议写出。
            for span in &mut inner {
                if span.get("styles").is_none() {
                    span["styles"] = Value::Array(vec![])
                }
            }
            append_hyperlink_span(&mut out, inner, Some(url));
        } else {
            let mut text = p.text.clone();
            i += 1;
            while let Some(next) = parts
                .get(i)
                .filter(|v| v.link.as_deref().and_then(target).is_none() && v.styles == p.styles)
            {
                text.push_str(&next.text);
                i += 1
            }
            append_text_span(&mut out, &newline(&text), &p.styles)
        }
    }
    out
}
/// 在表格等 HTML 环境中保留原始样式片段边界。
pub fn html(mut parts: Vec<Segment>, trim: bool) -> String {
    if trim {
        trim_edges(&mut parts)
    }
    parts.iter().map(Segment::html).collect()
}
/// 字母编号与罗马数字编号在标题、表内标签和正文共享一种表示。
pub(crate) fn word_marker(kind: u8, mut value: u64) -> String {
    if value == 0 || !(1..=4).contains(&kind) {
        return value.to_string();
    }
    let mut text = String::new();
    if kind <= 2 {
        for (n, label) in [
            (1000, "M"),
            (900, "CM"),
            (500, "D"),
            (400, "CD"),
            (100, "C"),
            (90, "XC"),
            (50, "L"),
            (40, "XL"),
            (10, "X"),
            (9, "IX"),
            (5, "V"),
            (4, "IV"),
            (1, "I"),
        ] {
            text.push_str(&label.repeat((value / n) as usize));
            value %= n;
        }
    } else {
        while value > 0 {
            value -= 1;
            text.insert(0, (b'A' + (value % 26) as u8) as char);
            value /= 26
        }
    }
    if kind.is_multiple_of(2) {
        text.make_ascii_lowercase()
    }
    text
}
#[derive(Default)]
pub(crate) struct ListPath {
    path: Vec<usize>,
    pub id: Option<i64>,
}
impl ListPath {
    /// DOC 和 RTF 都要补齐跳级的父层，使用下标保留穿插独立图片时的返回位置。
    pub fn group<'a>(
        &mut self,
        page: &'a mut Vec<Value>,
        id: Option<i64>,
        level: usize,
        start: Option<u64>,
    ) -> &'a mut Vec<Value> {
        use serde_json::json;
        let toc = id.is_none();
        let attr = if start.is_some() {
            "ordered"
        } else {
            "unordered"
        };
        if self.id != id {
            self.path.clear();
            self.id = id
        }
        self.path.truncate(level + 1);
        if !toc && self.path.len() == level + 1 {
            let mut parent = page.as_slice();
            for (i, &at) in self.path.iter().enumerate() {
                if i == level && parent[at]["attribute"] != attr {
                    self.path.clear();
                    break;
                }
                parent = parent[at]["content"].as_array().unwrap();
            }
        }
        let mut parent = page;
        for i in 0..=level {
            if i == self.path.len() {
                let mut v = if toc {
                    json!({"type":"index","ilevel":i,"content":[]})
                } else {
                    json!({"type":"list","attribute":attr,"ilevel":i,"content":[]})
                };
                if let Some(n) = start {
                    v["start"] = n.into()
                }
                self.path.push(parent.len());
                parent.push(v)
            }
            parent = parent[self.path[i]]["content"].as_array_mut().unwrap()
        }
        parent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 链接分组不丢失样式与可见空白，同时阻止危险协议。
    #[test]
    fn groups() {
        let parts = vec![
            Segment::new(" x", vec![], Some("#test")),
            Segment::new(" ", vec![S::Underline], Some("#test")),
            Segment::new("z ", vec![], Some("javascript:bad")),
        ];
        let v = spans(parts.clone(), true);
        assert_eq!(v.len(), 2);
        assert_eq!(v[0]["content"][1]["styles"][0], "underline");
        assert_eq!(v[1]["content"], "z");
        assert_eq!(
            html(parts, true),
            "<a href=\"#test\">x</a><a href=\"#test\"><u> </u></a>z"
        )
    }
}
