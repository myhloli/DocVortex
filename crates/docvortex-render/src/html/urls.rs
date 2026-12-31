//! 展示链接和图片只生成地址，不访问本地磁盘或发起网络请求。
use crate::markdown::assets::quote;
use docvortex_common::{
    assets::{
        MAX_GENERATED_SVG_BYTES, MAX_RASTER_IMAGE_BYTES, extract_generated_svg_fallback,
        parse_image_data_uri_limited, unescape_html,
    },
    unicode::is_space,
};
use percent_encoding::percent_decode_str;
use std::borrow::Cow;

/// 还原至多八层实体编码，过滤空字符串及不可见的控制字符。
fn normalize(value: &str) -> Option<Cow<'_, str>> {
    let mut result = Cow::Borrowed(value.trim_matches(is_space));
    for _ in 0..8 {
        if !result.contains('&') {
            break;
        }
        let next = unescape_html(&result);
        if *result == next {
            break;
        }
        result = Cow::Owned(next);
    }
    if matches!(result, Cow::Owned(_)) {
        result = Cow::Owned(result.trim_matches(is_space).into())
    }
    (!result.is_empty() && !result.bytes().any(|c| c.is_ascii_control())).then_some(result)
}
/// 只在第一个分隔符前允许合法的 ASCII 协议名。
fn scheme(s: &str) -> Option<(&str, &str)> {
    let (name, rest) = s.split_once(':')?;
    (name.as_bytes().first()?.is_ascii_alphabetic()
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+.-".contains(&c)))
    .then_some((name, rest))
}
/// 校验网络地址的主机，返回未经规范化的路径以检查转义后的父目录。
fn network_path(s: &str) -> Option<&str> {
    let (name, tail) = scheme(s)?;
    if !name.eq_ignore_ascii_case("https") && !name.eq_ignore_ascii_case("http") {
        return None;
    }
    let rest = tail.strip_prefix("//")?;
    let host = rest.split(['?', '#', '/']).next()?;
    let domain = host.rsplit('@').next()?;
    if domain.is_empty() || domain.starts_with(':') {
        return None;
    }
    if domain.contains(['[', ']']) {
        url::Url::parse(s).ok()?.host()?;
    }
    Some(&rest[host.len()..])
}
/// 以 UTF-8 百分号编码保留原始大小写和已有的转义。
fn encode(s: &str) -> String {
    quote(s, b"/:#?&=%@+,;!$'*")
}

/// 允许文内、相对和常用外链，拒绝协议相对地址及不可用的邮件或电话链接。
pub fn sanitize_link_url(url: &str) -> Option<String> {
    let value = normalize(url)?;
    if value.starts_with("//") || value.starts_with('\\') {
        return None;
    }
    if let Some((name, rest)) = scheme(&value) {
        if name.eq_ignore_ascii_case("tel") || name.eq_ignore_ascii_case("mailto") {
            let path = rest.split(['?', '#']).next()?;
            if path.is_empty() || path.strip_prefix("//").is_some_and(|v| !v.contains('/')) {
                return None;
            }
        } else {
            network_path(&value)?;
        }
    }
    Some(encode(&value))
}
/// 重复展开百分号编码，禁止隐藏的反斜杠、控制字符和上级路径分量。
fn safe_segments(path: &str) -> bool {
    let mut decoded = Cow::Borrowed(path);
    for _ in 0..8 {
        if !decoded.contains('%') {
            break;
        }
        let next = percent_decode_str(&decoded).decode_utf8_lossy();
        if next == decoded {
            break;
        }
        decoded = Cow::Owned(next.into_owned());
    }
    !decoded.contains('\\')
        && !decoded.bytes().any(|c| c.is_ascii_control())
        && !decoded.split('/').any(|part| part == "..")
}
/// 仅检查本地路径部分，查询串和片段不作为路径分量解析。
fn local_image(s: &str) -> bool {
    if s.starts_with("//") || s.contains('\\') || scheme(s).is_some() {
        return false;
    }
    let path = s.split(['?', '#']).next().unwrap_or_default();
    !path.is_empty() && safe_segments(path)
}
/// 拼接前独立检查资源根，根路径不得自带非空查询或片段。
fn safe_base(base: &str) -> Option<Cow<'_, str>> {
    let value = normalize(base)?;
    let rest = if let Some(rest) = network_path(&value) {
        rest
    } else if local_image(&value) {
        &value
    } else {
        return None;
    };
    let (head, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (path, query) = head.split_once('?').unwrap_or((head, ""));
    (query.is_empty() && fragment.is_empty() && safe_segments(path)).then_some(value)
}
/// 内联数据必须通过图片签名校验，SVG 仅接受带可信栅格回退的生成格式。
pub fn sanitize_image_source(source: &str, base: &str) -> Option<String> {
    sanitize_image_source_limited(
        source,
        base,
        MAX_GENERATED_SVG_BYTES,
        MAX_RASTER_IMAGE_BYTES,
    )
}
/// 对给定预算使用相同的 URL 策略，避免通过估算编码长度绕过限制。
pub(crate) fn sanitize_image_source_limited(
    source: &str,
    base: &str,
    svg_limit: usize,
    raster_limit: usize,
) -> Option<String> {
    let s = normalize(source)?;
    if s.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("data:")) {
        let (payload, extension) =
            parse_image_data_uri_limited(&s, svg_limit, raster_limit).ok()?;
        if extension == "svg" {
            extract_generated_svg_fallback(&payload).ok()?;
        }
        return Some(s.into_owned());
    }
    if network_path(&s).is_some() {
        return Some(encode(&s));
    }
    if !local_image(&s) {
        return None;
    }
    if s.starts_with('/') || base.is_empty() {
        return Some(encode(&s));
    }
    let root = safe_base(base)?;
    Some(encode(&format!(
        "{}/{}",
        root.trim_end_matches('/'),
        s.trim_start_matches('/')
    )))
}
