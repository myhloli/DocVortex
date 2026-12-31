//! 正文里的邮件和网络地址。裸域名只承认基线列出的常用后缀，避免把文件名当成链接。
use super::{inline::escaped_breaks, sanitize_link_url};
use docvortex_common::assets::escape_html;
use regex::Regex;
use std::{net::IpAddr, sync::LazyLock};

const TLDS: &[&str] = &[
    "ai", "app", "au", "biz", "br", "ca", "cloud", "cn", "com", "de", "dev", "edu", "eu", "fr",
    "gov", "hk", "in", "info", "io", "jp", "kr", "net", "nl", "nz", "online", "org", "ru", "sg",
    "shop", "site", "store", "tech", "tw", "uk", "xyz",
];
static HOST: LazyLock<Regex> = LazyLock::new(|| {
    let domain = r"(?:[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?\.){1,10}(?:[A-Za-z]{2,63}|xn--[A-Za-z0-9-]{2,59})";
    let edge = r"[A-Za-z0-9!#$%&'*+/=?^_{|}~-]";
    let local = format!(r"{edge}(?:[A-Za-z0-9.!#$%&'*+/=?^_{{|}}~-]{{0,62}}{edge})?");
    let ip = r"(?:localhost|(?:\d{1,3}\.){3}\d{1,3}|\[[0-9A-Fa-f:.]+\])";
    Regex::new(&format!(r"(?i)(?P<email>{local}@{domain})|(?P<explicit>https?://(?:{domain}|{ip}))|(?P<www>www\.{domain})|(?P<domain>{domain})")).unwrap()
});
static TAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?::\d{1,5})?(?:[/?#][A-Za-z0-9._~:/?#\[\]@!$&()*+,;=%-]*)?").unwrap()
});
static NEXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)https?://").unwrap());
static SCHEME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[A-Za-z][A-Za-z0-9+.-]*:[^\s]*\n?$").unwrap());

/// 删除句末标点及不配对的闭括号，保留地址自身的成对括号。
fn trim_candidate(s: &str) -> &str {
    let mut value = s.trim_end_matches(|c| ".,;:!?，。；：！？、".contains(c));
    let mut round = 0i64;
    let mut square = 0i64;
    for b in value.bytes() {
        match b {
            b'(' => round += 1,
            b')' => round -= 1,
            b'[' => square += 1,
            b']' => square -= 1,
            _ => {}
        }
    }
    loop {
        match value.as_bytes().last() {
            Some(b')') if round < 0 => round += 1,
            Some(b']') if square < 0 => square += 1,
            _ => return value,
        }
        value = &value[..value.len() - 1];
    }
}
/// 校验邮件的本地部分、裸域名后缀和显式地址的端口与 IP，不改写标签大小写。
fn href(candidate: &str, host: &str, kind: &str) -> Option<String> {
    let target = match kind {
        "email" => {
            if candidate.rsplit_once('@')?.0.contains("..") {
                return None;
            }
            format!("mailto:{candidate}")
        }
        "explicit" => candidate.to_owned(),
        _ => {
            if kind == "domain"
                && !TLDS.contains(&host.rsplit('.').next()?.to_ascii_lowercase().as_str())
            {
                return None;
            }
            format!("https://{candidate}")
        }
    };
    if kind != "email" {
        let raw = host.split_once("://").map_or(host, |(_, h)| h);
        if raw.starts_with('[') || raw.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
            raw.trim_matches(['[', ']']).parse::<IpAddr>().ok()?;
        }
        if let Some(suffix) = candidate
            .get(host.len()..)
            .and_then(|v| v.strip_prefix(':'))
        {
            suffix.split(['?', '#', '/']).next()?.parse::<u16>().ok()?;
        }
    }
    sanitize_link_url(&target)
}
/// 紧邻其它协议、路径或更长单词的片段不作为独立地址。
fn embedded(prefix: &str, kind: &str) -> bool {
    if kind == "explicit" {
        return false;
    }
    if prefix
        .as_bytes()
        .last()
        .is_some_and(|c| c.is_ascii_alphanumeric() || b"._%+@-".contains(c))
    {
        return true;
    }
    if kind != "email" && prefix.ends_with(['/', '\\']) {
        return true;
    }
    let start = prefix.char_indices().rev().nth(31).map_or(0, |(i, _)| i);
    SCHEME.is_match(&prefix[start..])
}
/// 在普通文字里插入合法链接。相邻 URL 以第二个协议前缀为界。
pub(super) fn linkify(text: &str, preserve: bool) -> String {
    if !text.contains('.') && !text.contains("://") {
        return escaped_breaks(text, preserve);
    }
    let mut out = String::new();
    let mut cursor = 0;
    let mut search = 0;
    while let Some(caps) = HOST.captures_at(text, search) {
        let m = caps.get(0).unwrap();
        let kind = ["email", "explicit", "www", "domain"]
            .into_iter()
            .find(|k| caps.name(k).is_some())
            .unwrap();
        let mut end = m.end();
        if kind != "email" {
            let tail = TAIL.find(&text[end..]).unwrap().as_str();
            end += NEXT.find(tail).map_or(tail.len(), |next| next.start());
        }
        search = end;
        if embedded(&text[..m.start()], kind) {
            continue;
        }
        let label = trim_candidate(&text[m.start()..end]);
        let Some(url) = href(label, m.as_str(), kind) else {
            continue;
        };
        out.push_str(&escaped_breaks(&text[cursor..m.start()], preserve));
        let label_html = escaped_breaks(label, preserve);
        out.push_str(&format!(
            r#"<a href="{}" rel="noopener noreferrer">{label_html}</a>"#,
            escape_html(&url, true)
        ));
        cursor = m.start() + label.len();
    }
    out.push_str(&escaped_breaks(&text[cursor..], preserve));
    out
}

#[cfg(test)]
mod tests {
    /// 协议前缀后的单个换行不能将同一地址的后半段错误转换成独立链接。
    #[test]
    fn scheme_with_final_newline() {
        assert!(!super::linkify("http://\nwww.example.eu", false).contains("<a "));
        assert!(super::linkify("site\nwww.example.eu", false).contains("<a "));
    }
}
