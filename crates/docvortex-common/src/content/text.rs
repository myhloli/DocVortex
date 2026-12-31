//! 文本连接只依据实际边界字符，保留原始正文中的样式及完整链接。
use crate::unicode::{category, is_decimal, is_digit, is_lower, is_space};
use regex::Regex;
use std::sync::LazyLock;
const HYPHENS: [char; 5] = ['-', '\u{00ad}', '\u{2010}', '\u{2011}', '\u{2043}'];

/// 找到位于断词符前的连续 ASCII 字母，排除数学减号和普通破折号。
fn trailing_word(s: &str) -> Option<&str> {
    let word = s.strip_suffix(HYPHENS)?;
    let before = word.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    (before.len() < word.len()).then(|| &word[before.len()..])
}
/// 只判定行末英文断词符，包括软连字符。
pub fn is_hyphen_at_line_end(s: &str) -> bool {
    trailing_word(s.trim_end_matches(is_space)).is_some()
}

/// 识别严格跨行的 ASCII URL，多条独立地址之间保留空格。
fn url_crosses(previous: &str, next: &str) -> bool {
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[^A-Za-z0-9])((?i-u:https?://|ftp://|www\.)[A-Za-z0-9._~:/?#\[\]@!$&'()*+,;=%-]+)").unwrap()
    });
    if !previous
        .as_bytes()
        .iter()
        .any(|b| matches!(b, b'h' | b'H' | b'f' | b'F' | b'w' | b'W'))
    {
        return false;
    }
    let s = format!("{previous}{next}");
    URL.captures_iter(&s).any(|cap| {
        cap.get(1)
            .is_some_and(|m| m.start() < previous.len() && m.end() > previous.len())
    })
}

/// 忽略有限样式标签、组合字符与不可见字符，保留公式和代码本身。
fn boundary(text: &str, reverse: bool) -> Option<char> {
    static STYLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)</?(?:sup|sub|b|strong|i|em|u|s|del|strike)\b[^>]*>").unwrap()
    });
    let visible = STYLE.replace_all(text, "");
    let mut iter = visible.trim_matches(is_space).chars();
    let show = |c: &char| !matches!(category(*c).as_bytes()[0], b'M' | b'C');
    if reverse {
        iter.rfind(show)
    } else {
        iter.find(show)
    }
}
/// 固定使用参照版本的汉字、假名和中日标点范围，不把韩文当作无空格文字。
pub fn unspaced(c: char) -> bool {
    "，。！？；：、（）【】《》〈〉「」『』〔〕［］｛｝".contains(c)
        || matches!(c as u32,0x3000..=0x303f|0x3040..=0x30ff|0x31f0..=0x31ff|0x3400..=0x4dbf|0x4e00..=0x9fff|0xf900..=0xfaff|0xff61..=0xff9f|0x1aff0..=0x1afff|0x1b000..=0x1b16f|0x20000..=0x2ee5f|0x2f800..=0x2fa1f|0x30000..=0x323af)
}

/// 返回只读前缀和分隔符，优先保证 URL、复合词、数字范围与英文断词正确。
pub fn resolve_text_line_boundary<'a>(previous: &'a str, next: &str) -> (&'a str, &'static str) {
    let p = previous.trim_end_matches(is_space);
    let n = next.trim_start_matches(is_space);
    let Some(first) = n.chars().next() else {
        return (p, "");
    };
    if p.is_empty() {
        return (p, "");
    }
    if url_crosses(p, n) {
        let separate = ["http://", "https://", "ftp://", "www."]
            .iter()
            .any(|prefix| {
                n.get(..prefix.len())
                    .is_some_and(|t| t.eq_ignore_ascii_case(prefix))
            });
        return (p, if separate { " " } else { "" });
    }
    if let Some(word) = trailing_word(p) {
        let acronym = word.len() > 1 && word.as_bytes().iter().all(u8::is_ascii_uppercase);
        let lower = word.to_ascii_lowercase();
        let hard = p.ends_with('-')
            && (matches!(
                lower.as_str(),
                "open"
                    | "non"
                    | "self"
                    | "cross"
                    | "anti"
                    | "pre"
                    | "post"
                    | "co"
                    | "semi"
                    | "multi"
                    | "quasi"
            ) || (matches!(
                lower.as_str(),
                "of" | "the" | "to" | "and" | "in" | "for" | "on" | "by" | "with"
            ) && p[..p.len() - 1 - word.len()].ends_with('-')));
        if is_lower(first) && !acronym && !hard {
            return (p.strip_suffix(HYPHENS).unwrap(), "");
        }
        return (p, "");
    }
    if is_digit(first)
        && p.strip_suffix(['-', '–'])
            .and_then(|v| v.chars().next_back())
            .is_some_and(is_decimal)
    {
        return (p, "");
    }
    let (Some(a), Some(b)) = (boundary(p, true), boundary(n, false)) else {
        return (p, "");
    };
    if unspaced(a)
        || unspaced(b)
        || matches!(category(a), "Ps" | "Pi")
        || matches!(category(b), "Pe" | "Pf")
        || ",.;:!?%".contains(b)
    {
        return (p, "");
    }
    (p, " ")
}

/// 用完整累计上下文连接物理行，可跨越三行以上的 URL。
pub fn merge_text_line_contents<T: AsRef<str>>(lines: impl IntoIterator<Item = T>) -> String {
    let mut out = String::new();
    for line in lines {
        let next = line.as_ref().trim_matches(is_space);
        if next.is_empty() {
            continue;
        }
        let (previous, sep) = resolve_text_line_boundary(&out, next);
        out.truncate(previous.len());
        out.push_str(sep);
        out.push_str(next);
    }
    out
}
/// 只在目标范围内平移码点，不引入一对多的兼容字符展开。
fn narrow(s: &str, all: bool) -> String {
    s.chars()
        .map(|c| {
            if matches!(c,'Ａ'..='Ｚ'|'ａ'..='ｚ'|'０'..='９') || all && ('！'..='～').contains(&c)
            {
                char::from_u32(c as u32 - 0xfee0).unwrap()
            } else {
                c
            }
        })
        .collect()
}
/// 全角英数转半角，标点原样保留。
pub fn full_to_half_exclude_marks(s: &str) -> String {
    narrow(s, false)
}
/// 转换全角 ASCII 范围的字母、数字和标点。
pub fn full_to_half(s: &str) -> String {
    narrow(s, true)
}
/// 去除行间公式首尾的反斜杠方括号，不改写内部正文。
pub fn clean_isolated_formula(s: &str) -> &str {
    let s = s.strip_prefix(r"\[").unwrap_or(s);
    s.strip_suffix(r"\]").unwrap_or(s).trim_matches(is_space)
}
/// 归一化公式编号，移除外层中英文括号。
pub fn normalize_formula_tag_content(s: &str) -> String {
    let text = full_to_half(s.trim_matches(is_space));
    let tag = text
        .strip_prefix(['(', '﹙'])
        .unwrap_or(&text)
        .trim_matches(is_space);
    tag.strip_suffix([')', '﹚'])
        .unwrap_or(tag)
        .trim_matches(is_space)
        .to_owned()
}
/// 准备编号合并前的无定界符正文。
pub fn normalize_formula_content_for_tag(s: &str) -> &str {
    clean_isolated_formula(s)
}
/// 仅在正文和编号都有内容时追加 LaTeX 编号命令。
pub fn build_tagged_formula_content(formula: &str, tag: &str) -> Option<String> {
    let f = normalize_formula_content_for_tag(formula);
    let n = normalize_formula_tag_content(tag);
    (!f.is_empty() && !n.is_empty()).then(|| format!(r"{f}\tag{{{n}}}"))
}

/// 与原版 splitlines 对齐，回车换行作为单个边界且末尾不补空行。
pub fn split_lines(s: &str) -> impl Iterator<Item = &str> {
    let mut rest = s;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let Some((i, c)) = rest.char_indices().find(|(_, c)| {
            matches!(
                c,
                '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{1c}'
                    ..='\u{1e}' | '\u{85}' | '\u{2028}' | '\u{2029}'
            )
        }) else {
            return Some(std::mem::take(&mut rest));
        };
        let line = &rest[..i];
        rest = &rest[i + c.len_utf8()..];
        if c == '\r' {
            rest = rest.strip_prefix('\n').unwrap_or(rest)
        }
        Some(line)
    })
}
