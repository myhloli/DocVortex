//! 识别论文元信息、摘要和作者机构。页首表格、前置正文和正文标题共用相同的文本证据。
use super::*;
use unicode_normalization::UnicodeNormalization;
/// 忽略全角、空白和标题末尾冒号的差别，仍要求整个标题匹配。
pub(crate) fn role(text: &str) -> Option<&'static str> {
    let v = text
        .nfkc()
        .filter(|&c| !ucd::is_space(c) && !matches!(c, ':' | '：'))
        .collect::<String>();
    match docvortex_common::assets::folded_path(&v).as_str() {
        "articleinfo" | "articleinformation" | "文章信息" | "论文信息" => Some("metadata"),
        "abstract" | "summary" | "摘要" | "内容摘要" => Some("abstract"),
        "affiliations" | "authoraffiliations" | "作者单位" | "作者机构" | "机构信息" => {
            Some("affiliations")
        }
        _ => None,
    }
}
/// 同一类元信息多次出现只构成一种字段证据。
pub(crate) fn metadata(text: &str) -> Option<&'static str> {
    static PATTERNS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:^(received|收稿|收稿日期)|^(revised|修订|修回)|^(accepted|录用|接受日期)|^(available\s+online|published|出版日期|发表日期)|^(key\s*words?|关键词|关键字)|(\bcorrespond(?:ing|ence)\b|通讯作者|通信作者|[\w.+-]+@[\w.-]+\.[a-z]{2,}))").unwrap()
    });
    let m = PATTERNS.captures(text.trim_matches(ucd::is_space))?;
    [
        "received",
        "revised",
        "accepted",
        "published",
        "keywords",
        "contact",
    ]
    .into_iter()
    .enumerate()
    .find_map(|(i, field)| m.get(i + 1).map(|_| field))
}
/// 归集版权、出版标识与短刊名，避免把它们算作表外正文。
pub(crate) fn publication(text: &str) -> bool {
    re!(r"(?i)copyright|©|\bjournal\b|\bissn\b|\bdoi\b|出版|版权所有").is_match(text)||
 text.split_whitespace().count()<=4&&re!(r"(?i)\b(?:review|editorial|letter|research article|original article)\b|综述|研究论文").is_match(text)
}

/// 删除符合表达式或函数调用语法的片段，保留括号内以比较符引出的自然语言范围。
pub(crate) fn residue(text: &str) -> String {
    const ID: &str = r"[A-Za-z\u00c0-\u02af\u0370-\u04ff][A-Za-z0-9_\u00c0-\u02af\u0370-\u04ff]*";
    static EXPR: LazyLock<Regex> = LazyLock::new(|| {
        let atom = format!(r"(?:{ID}|\d+(?:\.\d+)?)(?:\s*[(\[{{][^()\[\]{{}}\n]*[)\]}}])*");
        Regex::new(&format!(r"{atom}(?:\s*[+−\-*/=<>≤≥≠≈∝∈×÷^_]\s*{atom})+")).unwrap()
    });
    static CALL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"{ID}\s*\(([^()\n]*)\)")).unwrap());
    let normalized = text.nfkc().collect::<String>();
    let residue = EXPR.replace_all(&normalized, " ");
    let mut out = String::new();
    let mut start = 0;
    for cap in CALL.captures_iter(&residue) {
        if cap[1]
            .trim_start_matches(ucd::is_space)
            .starts_with(['<', '>', '≤', '≥'])
        {
            continue;
        }
        let m = cap.get(0).unwrap();
        out.push_str(&residue[start..m.start()]);
        out.push(' ');
        start = m.end();
    }
    out.push_str(&residue[start..]);
    out
}
/// 西里尔文至少有一个小写字母，声明排除函数时检查其后的括号。
pub(crate) fn cyrillic(text: &str, exclude_calls: bool) -> impl Iterator<Item = &str> {
    re!(r"\b[\u0400-\u04ff]{2,}\b")
        .find_iter(text)
        .filter(move |m| {
            (!exclude_calls
                || !text[m.end()..]
                    .trim_start_matches(ucd::is_space)
                    .starts_with(['(', '[']))
                && m.as_str().chars().all(ucd::is_alpha)
                && m.as_str().chars().any(ucd::is_lower)
        })
        .map(|m| m.as_str())
}
/// 连续自然语言词数以表达式之外的剩余文本为准。
pub(crate) fn prose(text: &str, minimum: usize) -> bool {
    let r = residue(text);
    re!(r"(?i)\b(?:where|with|when|from|that|then|the|this|these|which|is|are)\b").is_match(&r)
        || re!(r"[A-Za-z\d]+")
            .find_iter(&r)
            .filter(|m| m.len() >= 2 && m.as_str().bytes().all(|b| b.is_ascii_alphabetic()))
            .count()
            + cyrillic(&r, false).count()
            >= minimum
        || r.chars()
            .filter(|c| ('\u{3400}'..='\u{9fff}').contains(c))
            .count()
            >= minimum
}
