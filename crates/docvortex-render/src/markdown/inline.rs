//! 行内 Markdown 编码。文字保守转义，公式和代码独立处理，保留可见的带样式空白。
use super::super::LatexDelimitersConfig;
use docvortex_common::{
    assets::{escape_html, unescape_html},
    unicode::is_space,
};
use docvortex_schema::{
    InlineSpan,
    InlineStyle::{self, *},
};
use regex::{Captures, Regex};
use std::sync::LazyLock;

pub(super) static ENTITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"&([A-Za-z][A-Za-z0-9]*;|#[0-9]+;|#[xX][0-9A-Fa-f]+;)").unwrap());
/// 避免字面字符引用被阅读器再次解释。
pub(crate) fn escape_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.into();
    }
    ENTITY
        .replace_all(s, |c: &Captures| {
            if c[1].starts_with('#') || unescape_html(&c[0]) != c[0] {
                format!("&amp;{}", &c[1])
            } else {
                c[0].to_string()
            }
        })
        .into_owned()
}
/// 特殊字符前已经存在奇数个反斜杠时不重复转义。
pub(crate) fn conservative(s: &str) -> String {
    let mut escaped = false;
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if !escaped && matches!(c, '*' | '_' | '`' | '~' | '$') {
            out.push('\\')
        }
        out.push(c);
        escaped = c == '\\' && !escaped;
    }
    out
}
/// 类 HTML 文字按字面实体输出，其他部分只转义 Markdown 的行内特殊字符。
fn escape_plain(s: &str) -> String {
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"</?[A-Za-z][^<>\n]*>|<!--.*?-->|<![A-Za-z][^<>\n]*>|<\?[^<>\n]*\?>").unwrap()
    });
    let mut out = String::new();
    let mut cursor = 0;
    for tag in TAG.find_iter(s) {
        out.push_str(&escape_entities(&conservative(&s[cursor..tag.start()])));
        out.push_str(&escape_html(tag.as_str(), false));
        cursor = tag.end()
    }
    out.push_str(&escape_entities(&conservative(&s[cursor..])));
    out
}
/// 正文开头的 Markdown 标题或条目标记需要额外转义。
pub(crate) fn escape_prefix(s: &str) -> String {
    static MARKER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[ \t]{0,3}(#{1,6}|[+-])[ \t]").unwrap());
    let mut out = s.to_string();
    if let Some(c) = MARKER.captures(s) {
        out.insert(c.get(1).unwrap().start(), '\\')
    }
    out
}
/// 防止整行下划线或短横线被解析成分隔线。
pub(crate) fn escape_rule(s: &str) -> String {
    if !s.is_empty() && (s.bytes().all(|b| b == b'_') || s.bytes().all(|b| b == b'-')) {
        format!("\\{s}")
    } else {
        s.into()
    }
}
/// 计算不与正文冲突的最短反引号围栏。
pub(crate) fn fence(s: &str, minimum: usize) -> String {
    let mut n = 0usize;
    let mut length = minimum;
    for c in s.bytes() {
        if c == b'`' {
            n += 1;
            length = length.max(n + 1)
        } else {
            n = 0
        }
    }
    "`".repeat(length)
}
/// 代码换行替换为空格，首尾已有空格或反引号时在围栏内侧留白。
pub(crate) fn inline_code(s: &str) -> String {
    let s = s.replace("\r\n", " ").replace(['\r', '\n'], " ");
    let f = fence(&s, 1);
    if s.starts_with(['`', ' ']) || s.ends_with(['`', ' ']) {
        format!("{f} {s} {f}")
    } else {
        format!("{f}{s}{f}")
    }
}
/// 区分可直接写成 Markdown 包围符的组合。
fn wrapper(styles: &[InlineStyle]) -> Option<&'static str> {
    match styles {
        [Bold] => Some("**"),
        [Italic] => Some("*"),
        [Strikethrough] => Some("~~"),
        [Bold, Italic] | [Italic, Bold] => Some("***"),
        _ => None,
    }
}
/// 该组合必须保留 HTML 标签才能表达。
pub(crate) fn requires_html(styles: &[InlineStyle]) -> bool {
    !styles.is_empty() && wrapper(styles).is_none()
}
/// 按固定嵌套次序表达上下标、下划线、加粗、斜体、删除线及着重号。
pub(crate) fn html_styles(content: &str, styles: &[InlineStyle]) -> String {
    style_tags(content, styles, false)
}
/// 两种导出共用同一嵌套顺序，着重号由独立 HTML 样式表或 Markdown 行内样式控制。
pub(crate) fn style_tags(content: &str, styles: &[InlineStyle], stylesheet: bool) -> String {
    let mut s = content.to_owned();
    let script = if styles.contains(&Superscript) {
        (Superscript, "sup")
    } else {
        (Subscript, "sub")
    };
    for (style, tag) in [
        script,
        (Underline, "u"),
        (Bold, "strong"),
        (Italic, "em"),
        (Strikethrough, "s"),
    ] {
        if styles.contains(&style) {
            s = format!("<{tag}>{s}</{tag}>")
        }
    }
    if stylesheet && styles.contains(&Emphasis) {
        s = format!(r#"<span class="docvortex-text-emphasis">{s}</span>"#)
    } else if styles.contains(&Emphasis) {
        s = format!(
            r#"<span style="text-emphasis: dot; text-emphasis-position: under;">{s}</span>"#
        )
    }
    s
}
/// 样式包围正文核心，空格和制表符保留在标记外。
pub(crate) fn styled(s: &str, styles: &[InlineStyle], force_html: bool) -> String {
    if styles.is_empty() {
        return s.into();
    }
    let core = s.trim_matches([' ', '\t']);
    if core.is_empty() {
        return s.into();
    }
    let offset = s.len() - s.trim_start_matches([' ', '\t']).len();
    let value = if !force_html && let Some(w) = wrapper(styles) {
        format!("{w}{core}{w}")
    } else {
        html_styles(core, styles)
    };
    format!("{}{value}{}", &s[..offset], &s[offset + core.len()..])
}
/// 带视觉效果的纯空白按四列制表位展开，避免阅读器折叠。
fn visible_spaces(s: &str) -> String {
    let mut col = 0;
    let mut out = String::new();
    for ch in s.chars() {
        if ch == '\n' {
            col = 0;
            out.push_str("<br>");
            continue;
        }
        let count = if ch == '\t' { 4 - col % 4 } else { 1 };
        out.push_str(&"&nbsp;".repeat(count));
        col = if ch == '\r' { 0 } else { col + count };
    }
    out
}
/// 下划线和删除线覆盖的边缘空格使用可见字符，纯空白保留其余样式。
fn apply(s: &str, plain: &str, styles: &[InlineStyle]) -> String {
    if s.is_empty() || styles.is_empty() {
        return s.into();
    }
    let marker = if styles.contains(&Underline) {
        Some((Underline, "_"))
    } else if styles.contains(&Strikethrough) {
        Some((Strikethrough, "-"))
    } else {
        None
    };
    if let Some((effect, m)) = marker {
        let force = requires_html(styles);
        let leading = plain.len() - plain.trim_start_matches(' ').len();
        let trailing = plain.len() - plain.trim_end_matches(' ').len();
        if leading == plain.len() {
            let extra = styles
                .iter()
                .copied()
                .filter(|&v| v != effect)
                .collect::<Vec<_>>();
            return styled(&m.repeat(leading), &extra, force);
        }
        if leading + trailing > 0
            && s.starts_with(&plain[..leading])
            && s.ends_with(&plain[plain.len() - trailing..])
        {
            let visible = format!(
                "{}{}{}",
                m.repeat(leading),
                &s[leading..s.len() - trailing],
                m.repeat(trailing)
            );
            return styled(&visible, styles, force);
        }
    }
    if !plain.is_empty()
        && plain.trim_matches(is_space).is_empty()
        && (marker.is_some() || styles.contains(&Emphasis))
    {
        return html_styles(&visible_spaces(plain), styles);
    }
    styled(s, styles, false)
}
/// 方括号前无转义字符时补上，保留调用方已经处理的标签。
fn escape_label(label: &str) -> String {
    let mut out = String::new();
    let mut previous = None;
    for c in label.chars() {
        if matches!(c, '[' | ']') && previous != Some('\\') {
            out.push('\\')
        }
        out.push(c);
        previous = Some(c)
    }
    out
}
/// 转义目标中的空格和圆括号，普通链接另外编码反斜杠。
fn destination(url: &str) -> String {
    url.replace(' ', "%20")
        .replace('(', "%28")
        .replace(')', "%29")
}
/// 根据标签是否包含 HTML 决定链接语法，空地址直接保留标签。
fn link(label: &str, url: &str, html: bool) -> String {
    if label.is_empty() || url.is_empty() || url == "." {
        return label.into();
    }
    if html {
        format!(r#"<a href="{}">{label}</a>"#, escape_html(url, true))
    } else {
        format!(
            "[{}]({})",
            escape_label(label),
            destination(&url.replace('\\', "%5C"))
        )
    }
}
/// 目录和内部跳转共享相同的锚点编码。
pub fn render_internal_link(label: &str, anchor: &str) -> String {
    format!("[{}](#{})", escape_label(label), destination(anchor))
}
/// 按所在 Markdown 或 HTML 语境对独立行内节点编码。
pub(crate) fn render(
    spans: &[InlineSpan],
    delimiters: &LatexDelimitersConfig,
    html: bool,
) -> String {
    let mut out = String::new();
    for span in spans {
        let piece = match span {
            InlineSpan::Text { content, styles } => {
                if html {
                    html_styles(&escape_html(content, false), styles)
                } else {
                    apply(&escape_plain(content), content, styles)
                }
            }
            InlineSpan::EquationInline { content } => {
                let math = delimiters.inline.wrap(content);
                if html {
                    escape_html(&math, false)
                } else {
                    math
                }
            }
            InlineSpan::CodeInline { content } => {
                if html {
                    format!("<code>{}</code>", escape_html(content, false))
                } else {
                    inline_code(content)
                }
            }
            InlineSpan::Hyperlink { url, content } => {
                let label = render(content, delimiters, html);
                let complex = content
                    .iter()
                    .any(|c| matches!(c,InlineSpan::Text{styles,..} if requires_html(styles)));
                link(&label, url, html || complex)
            }
        };
        out.push_str(&piece)
    }
    out
}
/// 供宿主组合独立 Markdown 片段。
pub fn render_inline_content(spans: &[InlineSpan], delimiters: &LatexDelimitersConfig) -> String {
    render(spans, delimiters, false)
}
