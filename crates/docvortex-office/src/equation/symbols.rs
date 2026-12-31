//! MathType 原生编码、字体位置、修饰符与字符连续区间。
use super::reader::{Broken, Parsed};
use serde::Deserialize;
use std::{collections::BTreeMap, sync::LazyLock};

#[derive(Deserialize)]
struct Tables {
    chars: BTreeMap<char, String>,
    symbol: BTreeMap<u16, u16>,
    extra: BTreeMap<u16, u16>,
    pua: BTreeMap<u16, String>,
}
static MAP: LazyLock<Tables> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../resources/office/mtef.json"))
        .expect("MTEF 字符表")
});
pub(super) enum Symbol {
    Unicode(char),
    Command(String),
}
/// 第五版私用字符保持 MathType 自带的数学语义，不建议按字体外观猜读。
pub(super) fn mtcode(code: u16) -> Parsed<Symbol> {
    if code < 32 {
        return Err(Broken);
    }
    if !(0xe000..=0xf8ff).contains(&code) {
        return Ok(Symbol::Unicode(char::from_u32(code.into()).ok_or(Broken)?));
    }
    if let Some(v) = MAP.pua.get(&code) {
        return Ok(Symbol::Command(v.clone()));
    }
    let (cmd, base, first) = match code {
        0xf000..=0xf019 => ("mathfrak", 0xf000, b'A'),
        0xf01a..=0xf033 => ("mathfrak", 0xf01a, b'a'),
        0xf080..=0xf099 => ("mathbb", 0xf080, b'A'),
        0xf100..=0xf119 => ("mathcal", 0xf100, b'A'),
        _ => return Err(Broken),
    };
    Ok(Symbol::Command(format!(
        "\\{cmd}{{{}}}",
        char::from(first + (code - base) as u8)
    )))
}
/// 在缺少 MTCode 时才使用指定字体位置，拒绝未定义的 Windows-1252 字节。
pub(super) fn position(encoding: &str, pos: u16) -> Parsed<Symbol> {
    let code = match encoding.trim().to_ascii_lowercase().as_str() {
        "mtcode" => return mtcode(pos),
        "symbol" => *MAP.symbol.get(&pos).ok_or(Broken)?,
        "mtextra" => *MAP.extra.get(&pos).ok_or(Broken)?,
        "winallbasiccodepages" | "windowsansi" | "windows-1252" | "cp1252" | "unicode" => {
            if pos > 255 {
                return mtcode(pos);
            }
            if matches!(pos, 129 | 141 | 143 | 144 | 157) {
                return Err(Broken);
            }
            return Ok(Symbol::Unicode(
                crate::binary::decode(&[pos as u8], 1252)
                    .chars()
                    .next()
                    .ok_or(Broken)?,
            ));
        }
        _ => return Err(Broken),
    };
    Ok(Symbol::Unicode(char::from_u32(code.into()).ok_or(Broken)?))
}
/// 数学字符和普通文本的转义方式不同。
fn math_char(c: char) -> Parsed<String> {
    if let Some(v) = MAP.chars.get(&c) {
        return Ok(v.clone());
    }
    Ok(match c {
        '\\' => "\\backslash ".into(),
        '#' | '$' | '%' | '&' | '_' | '{' | '}' => format!("\\{c}"),
        '~' => "\\sim ".into(),
        '^' => "\\hat{}".into(),
        c if c < ' ' => return Err(Broken),
        _ => c.to_string(),
    })
}
/// 连续文本整体转义，避免跨字符错误合并命令。
fn escape(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\textbackslash{}"),
            '^' => out.push_str("\\textasciicircum{}"),
            '~' => out.push_str("\\textasciitilde{}"),
            '#' | '$' | '%' | '&' | '_' | '{' | '}' => {
                out.push('\\');
                out.push(c)
            }
            _ => out.push(c),
        }
    }
    out
}
/// 第五版同字体连续文本与函数必须先合并。只有函数首字符含开始标记。
pub(super) fn run(text: &str, face: i32) -> String {
    if face != 2 {
        return format!("\\text{{{}}}", escape(text));
    }
    if matches!(
        text,
        "arccos"
            | "arcsin"
            | "arctan"
            | "cos"
            | "cosh"
            | "cot"
            | "coth"
            | "csc"
            | "det"
            | "exp"
            | "gcd"
            | "hom"
            | "ker"
            | "lg"
            | "lim"
            | "ln"
            | "log"
            | "max"
            | "min"
            | "sec"
            | "sin"
            | "sinh"
            | "sup"
            | "tan"
            | "tanh"
    ) {
        format!("\\{text} ")
    } else {
        format!("\\operatorname{{{text}}}")
    }
}
/// 制作装饰符的前后缀，逆序叠加前缀以线性开销保持多重修饰。
fn decorated(value: String, marks: &[u8]) -> Parsed<String> {
    if marks.is_empty() {
        return Ok(value);
    }
    let mut out = String::new();
    for &mark in marks.iter().rev() {
        let cmd = match mark {
            2 => "dot",
            3 => "ddot",
            4 => "overset{\\ldots}",
            5 | 6 | 18 => continue,
            7 => {
                out.push_str("{}'");
                continue;
            }
            8 => "widetilde",
            9 => "widehat",
            10 => "not",
            11 => "overrightarrow",
            12 => "overleftarrow",
            13 => "overleftrightarrow",
            14 => "overrightharpoon",
            15 => "overleftharpoon",
            16 => "bar",
            17 => "overline",
            19 => "overparen",
            20 | 31 => "underparen",
            21 => "xcancel",
            22 => "cancel",
            23 => "bcancel",
            24 => "overset{\\cdots}",
            25 => "underset{\\cdot}",
            26 => "underset{\\cdot\\cdot}",
            27 => "underset{\\cdots}",
            28 => "underset{\\cdots\\cdot}",
            29 => "underline",
            30 => "underset{\\sim}",
            32 => "underset{\\frown}",
            33 => "underrightarrow",
            34 => "underleftarrow",
            35 => "underleftrightarrow",
            36 => "underrightharpoon",
            37 => "underleftharpoon",
            _ => return Err(Broken),
        };
        out.push('\\');
        out.push_str(cmd);
        out.push('{');
    }
    out.push_str(&value);
    for mark in marks {
        out.push_str(match mark {
            5 => "'",
            6 => "''",
            7 => "",
            18 => "'''",
            _ => "}",
        })
    }
    Ok(out)
}
/// 在修饰完毕后叠加罗马体、粗体和斜体属性。
pub(super) fn render(symbol: Symbol, marks: &[u8], style: u8, face: i32) -> Parsed<String> {
    let raw = match symbol {
        Symbol::Unicode(c) => math_char(c)?,
        Symbol::Command(s) => s,
    };
    let mut v = decorated(raw, marks)?;
    if matches!(face, 1 | 12) {
        v = format!("\\mathrm{{{v}}}")
    }
    Ok(match style {
        1 => format!("\\mathbf{{{v}}}"),
        2 => format!("\\mathit{{{v}}}"),
        3 => format!("\\boldsymbol{{\\mathit{{{v}}}}}"),
        _ => v,
    })
}
