//! 公开行内节点和样式的严格校验。只合并语义完全相同的相邻节点。
use crate::{LinkPolicy, Result, invalid, sanitize_hyperlink_target};
use serde::{Deserialize, Deserializer, Serialize, de::Error};
use serde_json::Value;

wire_enum!(InlineStyle {
    Bold=>"bold", Italic=>"italic", Underline=>"underline", Emphasis=>"emphasis",
    Strikethrough=>"strikethrough", Superscript=>"superscript", Subscript=>"subscript"
});
pub const INLINE_STYLE_ORDER: &[InlineStyle] = InlineStyle::ALL;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum InlineSpan {
    Text {
        #[serde(deserialize_with = "nonempty")]
        content: String,
        #[serde(default, deserialize_with = "styles")]
        styles: Vec<InlineStyle>,
    },
    EquationInline {
        #[serde(deserialize_with = "formula")]
        content: String,
    },
    CodeInline {
        #[serde(deserialize_with = "nonempty")]
        content: String,
    },
    Hyperlink {
        #[serde(deserialize_with = "target")]
        url: String,
        #[serde(deserialize_with = "non_link_children")]
        content: Vec<InlineSpan>,
    },
}

/// 严格要求非空字符串，普通文字和代码允许仅含空白。
pub(crate) fn nonempty<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    let value = String::deserialize(d)?;
    if value.is_empty() {
        return Err(D::Error::custom("String should have at least 1 character"));
    }
    Ok(value)
}

/// 行内公式须有正文，保留边缘空白和所有原始字符。
fn formula<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    let value = nonempty(d)?;
    if value.trim().is_empty() {
        return Err(D::Error::custom(
            "inline equation content must not be blank",
        ));
    }
    Ok(value)
}

/// 不允许在链接中再次嵌套链接。
fn non_link_children<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<Vec<InlineSpan>, D::Error> {
    let value = Vec::<InlineSpan>::deserialize(d)?;
    if value.is_empty()
        || value
            .iter()
            .any(|c| matches!(c, InlineSpan::Hyperlink { .. }))
    {
        return Err(D::Error::custom(
            "hyperlink must contain non-link inline spans",
        ));
    }
    Ok(value)
}

/// 只接收安全的文档链接，校验后保留原始写法。
fn target<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    let value = nonempty(d)?;
    sanitize_hyperlink_target(&value, LinkPolicy::INLINE)
        .map(ToOwned::to_owned)
        .ok_or_else(|| D::Error::custom("hyperlink span url is unsafe or malformed"))
}

/// 行内样式按协议固定顺序稳定去重，拒绝同时使用上下标。
pub fn normalize_styles(mut values: Vec<InlineStyle>) -> Result<Vec<InlineStyle>> {
    values.sort_unstable();
    values.dedup();
    if values.contains(&InlineStyle::Superscript) && values.contains(&InlineStyle::Subscript) {
        return Err(invalid(
            "text span cannot be both superscript and subscript",
        ));
    }
    Ok(values)
}

/// 将样式校验错误返回给 JSON 解码器。
fn styles<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Vec<InlineStyle>, D::Error> {
    normalize_styles(Vec::deserialize(d)?).map_err(D::Error::custom)
}

impl InlineSpan {
    /// 创建无样式的文本节点，空字符串请使用空节点列表表示。
    pub fn text(s: impl Into<String>) -> Self {
        Self::Text {
            content: s.into(),
            styles: Vec::new(),
        }
    }

    /// 提取叶子正文，链接的正文需查看子节点。
    pub fn value(&self) -> Option<&str> {
        match self {
            Self::Text { content, .. }
            | Self::EquationInline { content }
            | Self::CodeInline { content } => Some(content),
            Self::Hyperlink { .. } => None,
        }
    }

    /// 取不含标记或定界符的连续可见文字。
    pub fn plain_text(&self) -> String {
        match self {
            Self::Hyperlink { content, .. } => inline_text(content),
            _ => self.value().unwrap_or_default().to_owned(),
        }
    }
}

/// 提取整个行内序列的可见文本，不把 URL 插入正文。
pub fn inline_text(spans: &[InlineSpan]) -> String {
    let mut s = String::new();
    for span in spans {
        match span {
            InlineSpan::Hyperlink { content, .. } => s.push_str(&inline_text(content)),
            _ => s.push_str(span.value().unwrap_or_default()),
        }
    }
    s
}

/// 在尾部合并相邻同样式文本或同目标链接，跨相邻链接边界的文本也参与合并。
pub fn push_inline(out: &mut Vec<InlineSpan>, span: InlineSpan) {
    match (out.last_mut(), span) {
        (
            Some(InlineSpan::Text { content, styles }),
            InlineSpan::Text {
                content: next,
                styles: other,
            },
        ) if *styles == other => content.push_str(&next),
        (
            Some(InlineSpan::Hyperlink { content, url }),
            InlineSpan::Hyperlink {
                content: more,
                url: other,
            },
        ) if *url == other => {
            for child in more {
                push_inline(content, child);
            }
        }
        (_, InlineSpan::Hyperlink { url, content }) => out.push(InlineSpan::Hyperlink {
            url,
            content: normalize_inline_spans(content),
        }),
        (_, other) => out.push(other),
    }
}

/// 对完整行内内容执行一次线性归并，保留代码及公式之间的边界。
pub fn normalize_inline_spans(spans: Vec<InlineSpan>) -> Vec<InlineSpan> {
    let mut out = Vec::with_capacity(spans.len());
    for span in spans {
        push_inline(&mut out, span);
    }
    out
}

/// 按判别字段读取单一行内对象，不额外合并其链接内容。
pub fn parse_inline_span(value: Value) -> Result<InlineSpan> {
    Ok(serde_json::from_value(value)?)
}

/// 严格校验并规范化一组行内对象。
pub fn parse_inline_spans(value: Value) -> Result<Vec<InlineSpan>> {
    Ok(normalize_inline_spans(serde_json::from_value(value)?))
}

impl InlineSpan {
    /// 验证宿主直接构建的节点，诊断非法链接、空内容和非规范样式。
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Text { content, styles } => {
                if content.is_empty() {
                    return Err(invalid("String should have at least 1 character"));
                }
                if normalize_styles(styles.clone())? != *styles {
                    return Err(invalid("text span styles are not normalized"));
                }
            }
            Self::EquationInline { content } if content.trim().is_empty() => {
                return Err(invalid("inline equation content must not be blank"));
            }
            Self::CodeInline { content } if content.is_empty() => {
                return Err(invalid("String should have at least 1 character"));
            }
            Self::Hyperlink { content, url } => {
                if sanitize_hyperlink_target(url, LinkPolicy::INLINE) != Some(url.as_str()) {
                    return Err(invalid("hyperlink span url is unsafe or malformed"));
                }
                if content.is_empty() || content.iter().any(|s| matches!(s, Self::Hyperlink { .. }))
                {
                    return Err(invalid("hyperlink must contain non-link inline spans"));
                }
                for child in content {
                    child.validate()?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}
