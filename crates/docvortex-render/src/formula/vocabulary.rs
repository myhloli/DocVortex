//! 各写入器共用版本化词表。只检查词法边界，不根据论文中的未知命令猜测宏的含义。
use super::{Token, tokens};
use docvortex_common::content::tex::CommandName;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

#[derive(serde::Deserialize)]
struct Symbols {
    commands: HashSet<String>,
    letters: HashMap<String, char>,
}
static SYMBOLS: LazyLock<Symbols> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../resources/math/latex2mathml-commands.json"
    ))
    .expect("数学符号数据")
});

/// 数学书写器的内建宏集合不同。只处理旧版本可识别的控制词；数学字体前缀沿用其字体分派。
pub(super) fn unresolved(source: &str) -> bool {
    tokens(source).any(|(kind, range)| {
        let s = &source[range];
        matches!(kind, Token::CommandName(_))
            && s.strip_prefix('\\')
                .is_some_and(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_alphabetic()))
            && !s.starts_with(r"\math")
            && !SYMBOLS.commands.contains(s)
    })
}

/// 固定版直接写出的 aligned 不能在 XML 表格以外容纳对齐符；PDF 有独立的对齐环境转换。
pub(super) fn invalid_alignment(source: &str) -> bool {
    if !source.contains('&') || !source.contains("aligned") {
        return false;
    }
    let mut env = Vec::new();
    for (t, r) in tokens(source) {
        match t {
            Token::CommandName(CommandName::BeginEnvironment) => {
                env.push(source[r].ends_with("{aligned}"))
            }
            Token::CommandName(CommandName::EndEnvironment) => {
                env.pop();
            }
            Token::Ampersand if env.last() == Some(&true) => return true,
            _ => {}
        }
    }
    false
}

/// 只有完整匹配上单字母控制词才转成数学 Unicode。多字符组保持样式，普通字母不受影响。
pub(super) fn styled_letters(source: &str) -> Cow<'_, str> {
    if !source.contains(r"\math") {
        return Cow::Borrowed(source);
    }
    let mut next = 0;
    let mut result = String::new();
    for (t, r) in tokens(source) {
        if r.start < next || !matches!(t, Token::CommandName(_)) {
            continue;
        }
        let Some(letter) = source
            .get(r.start..r.end + 3)
            .and_then(|name| SYMBOLS.letters.get(name))
        else {
            continue;
        };
        result.push_str(&source[next..r.start]);
        result.push(*letter);
        next = r.end + 3;
    }
    if next == 0 {
        return Cow::Borrowed(source);
    }
    result.push_str(&source[next..]);
    Cow::Owned(result)
}
