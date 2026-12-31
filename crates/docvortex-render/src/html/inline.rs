//! 行内 HTML 的文字、公式、样式和跳转目标。
use super::{autolink::linkify, sanitize_link_url, sanitizer::valid_text};
use crate::markdown::{assets::quote, inline::style_tags};
use docvortex_common::{assets::escape_html, unicode::is_space};
use docvortex_schema::InlineSpan;
use percent_encoding::percent_decode_str;
use std::collections::HashMap;
pub(super) type Targets = HashMap<String, String>;

/// 将所有换行统一为 LF，正文及公式属性共享相同的非法字符替换规则。
fn normalized(s: &str) -> String {
    valid_text(s).replace("\r\n", "\n").replace('\r', "\n")
}
/// 普通正文换行转成显式换行，保留空白的算法块使用原换行。
pub(super) fn escaped_breaks(s: &str, preserve: bool) -> String {
    let escaped = escape_html(&normalized(s), false);
    if preserve {
        escaped
    } else {
        escaped.replace('\n', "<br>\n")
    }
}
/// 仅中和数学内容里奇数反斜杠构成的闭定界符，属性仍携带完整语义公式。
pub(super) fn math(s: &str, display: bool) -> String {
    let value = s.trim_matches(is_space);
    if value.is_empty() {
        return String::new();
    }
    let value = normalized(value);
    let attr = escape_html(&value, true);
    let close = if display { ']' } else { ')' };
    let mut body = String::new();
    let mut escaped = false;
    for c in value.chars() {
        if c == close && escaped {
            body.push_str("mathclose{");
            body.push(close);
            body.push('}')
        } else {
            body.push(c)
        }
        escaped = c == '\\' && !escaped;
    }
    let text = escape_html(&body, false);
    if display {
        format!(
            "<div class=\"docvortex-math docvortex-math--block\" data-block-type=\"equation\" data-formula-display=\"block\" data-docvortex-latex=\"{attr}\">\\[\n{text}\n\\]</div>"
        )
    } else {
        format!(
            r#"<span class="docvortex-math docvortex-math--inline" data-block-type="equation" data-formula-display="inline" data-docvortex-latex="{attr}">\({text}\)</span>"#
        )
    }
}
/// 根据可见目标重写内部书签，失效链接直接返回标签正文。
fn hyperlink(url: &str, children: String, targets: Option<&Targets>) -> String {
    let Some(mut safe) = sanitize_link_url(url).filter(|v| v != ".") else {
        return children;
    };
    if let Some(fragment) = safe.strip_prefix('#')
        && let Some(targets) = targets
    {
        let name = percent_decode_str(fragment).decode_utf8_lossy();
        let Some(target) = targets.get(name.trim_matches(is_space)) else {
            return children;
        };
        safe = format!("#{}", quote(target, b""))
    }
    format!(
        r#"<a href="{}" rel="noopener noreferrer">{children}</a>"#,
        escape_html(&safe, true)
    )
}
/// 只有正文启用自动链接，链接子项不再套用自动链接。算法保留换行和连续公式间距。
pub(super) fn spans(
    spans_in: &[InlineSpan],
    targets: Option<&Targets>,
    links: bool,
    algorithm: bool,
) -> String {
    let mut html = String::new();
    let mut previous = false;
    for span in spans_in {
        let content = match span {
            InlineSpan::Text { content, styles } => {
                let s = if links {
                    linkify(content, algorithm)
                } else {
                    escaped_breaks(content, algorithm)
                };
                let styled = if s.is_empty() {
                    s
                } else {
                    style_tags(&s, styles, true)
                };
                if !styles.is_empty()
                    && !content.is_empty()
                    && (content.starts_with(' ')
                        || content.ends_with(' ')
                        || content.contains(['\n', '\t'])
                        || content.contains("  "))
                {
                    format!(r#"<span class="docvortex-preserve-whitespace">{styled}</span>"#)
                } else {
                    styled
                }
            }
            InlineSpan::CodeInline { content } => {
                format!("<code>{}</code>", escaped_breaks(content, true))
            }
            InlineSpan::EquationInline { content } => math(content, false),
            InlineSpan::Hyperlink { url, content } => {
                hyperlink(url, spans(content, None, false, algorithm), targets)
            }
        };
        if content.is_empty() {
            continue;
        }
        let current = matches!(span, InlineSpan::EquationInline { .. });
        if algorithm && previous && current {
            html.push(' ')
        }
        html.push_str(&content);
        previous = current;
    }
    html
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 相邻地址分别渲染，普通文件名和无效端口不产生链接。
    #[test]
    fn links() {
        let out = linkify(
            "https://one.example/ahttps://two.example/b, mail+tag@test.com hello.txt http://test.com:99999/",
            false,
        );
        assert_eq!(out.matches("<a href=").count(), 3);
        assert!(out.contains("a</a><a href=\"https://two.example/b\""));
        assert!(out.contains("mailto:mail+tag@test.com"));
        assert!(out.ends_with("hello.txt http://test.com:99999/"))
    }
    /// 公式属性保留原意，文本中的闭定界符只在奇数个反斜杠时替换。
    #[test]
    fn formula_boundary() {
        let out = math(r"a\)b\\)c", false);
        assert!(out.contains(r#"data-docvortex-latex="a\)b\\)c""#));
        assert!(out.contains(r"a\mathclose{)}b\\)c"))
    }
}
