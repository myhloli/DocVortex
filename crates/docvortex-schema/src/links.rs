//! 不执行网络请求或文件读写的路径和链接策略。
use crate::{Result, invalid};
pub const DEFAULT_EXTERNAL_HYPERLINK_SCHEMES: &[&str] = &["http", "https", "mailto", "tel"];
pub const OFFICE_EXTERNAL_HYPERLINK_SCHEMES: &[&str] = &["http", "https", "mailto", "tel", "ftp"];

#[derive(Debug, Clone, Copy)]
pub struct LinkPolicy<'a> {
    pub allowed_schemes: &'a [&'a str],
    pub allow_relative: bool,
    pub allow_fragment: bool,
    pub allow_root_relative: bool,
}
impl Default for LinkPolicy<'_> {
    /// 默认仅允许无需本地路径的文档链接。
    fn default() -> Self {
        Self {
            allowed_schemes: DEFAULT_EXTERNAL_HYPERLINK_SCHEMES,
            allow_relative: false,
            allow_fragment: false,
            allow_root_relative: false,
        }
    }
}
impl LinkPolicy<'_> {
    pub const INLINE: Self = Self {
        allowed_schemes: OFFICE_EXTERNAL_HYPERLINK_SCHEMES,
        allow_relative: true,
        allow_fragment: true,
        allow_root_relative: false,
    };
}

/// 在路径、查询或片段之前识别合法 URI 协议前缀。
fn scheme(value: &str) -> Option<(&str, &str)> {
    let (name, rest) = value.split_once(':')?;
    (name.as_bytes().first()?.is_ascii_alphabetic()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c)))
    .then_some((name, rest))
}

/// 拒绝控制字符、反斜杠、尖括号及协议相对地址。
fn bad_url(value: &str) -> bool {
    value.is_empty()
        || value.starts_with("//")
        || value.contains(['<', '>', '\\'])
        || value.bytes().any(|c| c.is_ascii_control())
}

/// 验证目标的结构与白名单，保留原始大小写、百分号转义和空格。
pub fn sanitize_hyperlink_target<'a>(value: &'a str, policy: LinkPolicy<'_>) -> Option<&'a str> {
    let value = value.trim();
    if value == "." || bad_url(value) {
        return None;
    }
    if let Some((name, rest)) = scheme(value) {
        if !policy
            .allowed_schemes
            .iter()
            .any(|s| s.eq_ignore_ascii_case(name))
        {
            return None;
        }
        if ["http", "https", "ftp"]
            .iter()
            .any(|s| s.eq_ignore_ascii_case(name))
        {
            let authority = rest.strip_prefix("//")?.split(['/', '?', '#']).next()?;
            let host = authority.rsplit('@').next()?;
            if host.is_empty() || host.starts_with(':') {
                return None;
            }
            if host.contains(['[', ']']) {
                url::Url::parse(value).ok()?.host()?;
            }
        } else if rest
            .trim_start_matches("//")
            .split(['?', '#'])
            .next()?
            .is_empty()
            || (rest.starts_with("//") && !rest[2..].split(['?', '#']).next()?.contains('/'))
        {
            return None;
        }
        return Some(value);
    }
    if let Some(id) = value.strip_prefix('#') {
        return (policy.allow_fragment && !id.trim().is_empty()).then_some(value);
    }
    (policy.allow_relative && (policy.allow_root_relative || !value.starts_with('/')))
        .then_some(value)
}

/// 只允许规范化后位于输出根下的 POSIX 相对路径，并同时排除 Windows 盘符。
pub fn validate_image_sidecar_path(value: &str) -> Result<String> {
    if value.is_empty()
        || value == "."
        || value.starts_with('/')
        || value.contains('\\')
        || value.bytes().any(|c| c.is_ascii_control())
        || scheme(value.trim_start()).is_some()
        || value.split('/').any(|part| part == "..")
    {
        return Err(invalid(format!("Unsafe image sidecar path: {value}")));
    }
    let path = value
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect::<Vec<_>>()
        .join("/");
    if path.is_empty() {
        return Err(invalid(format!("Unsafe image sidecar path: {value}")));
    }
    Ok(path)
}

/// 接受无凭据、端口合法的绝对 HTTP(S) 地址，仅执行本地结构校验。
pub fn validate_remote_image_url(value: &str) -> Result<&str> {
    let text = value.trim();
    let error = || invalid(format!("Unsafe remote image URL: {value}"));
    if bad_url(text) {
        return Err(error());
    }
    let (_, rest) = scheme(text).ok_or_else(error)?;
    let host = rest
        .strip_prefix("//")
        .and_then(|s| s.split(['/', '?', '#']).next())
        .ok_or_else(error)?;
    let parsed = url::Url::parse(text).map_err(|_| error())?;
    if host.is_empty() || !matches!(parsed.scheme(), "http" | "https") || parsed.host().is_none() {
        return Err(error());
    }
    if host.contains('@') {
        return Err(invalid(format!(
            "Remote image URL must not contain credentials: {value}"
        )));
    }
    Ok(text)
}
