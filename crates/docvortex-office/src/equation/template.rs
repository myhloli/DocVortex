//! MTEF 模板的有序槽位对齐。版本只影响选择器语义，不干预宿主文档。
use super::reader::{Broken, Parsed, Part};

/// 省略空的上下标，保留完整参数分组。
fn scripts(low: &str, high: &str) -> String {
    let mut s = String::new();
    if !low.is_empty() {
        s.push_str(&format!("_{{{low}}}"))
    }
    if !high.is_empty() {
        s.push_str(&format!("^{{{high}}}"))
    }
    s
}
/// 处理可选根指数。
fn root(main: &str, index: &str, nth: bool) -> String {
    if nth && !index.is_empty() {
        format!("\\sqrt[{index}]{{{main}}}")
    } else {
        format!("\\sqrt{{{main}}}")
    }
}
/// 左右定界符，末项为第 5 版双中括号。
const PAIRS: [(&str, &str); 9] = [
    ("\\langle", "\\rangle"),
    ("(", ")"),
    ("\\{", "\\}"),
    ("[", "]"),
    ("|", "|"),
    ("\\|", "\\|"),
    ("\\lfloor", "\\rfloor"),
    ("\\lceil", "\\rceil"),
    ("\\llbracket", "\\rrbracket"),
];
/// 防止控制词与其后的变量粘合。
fn delimiter(s: &str) -> String {
    if s.strip_prefix('\\')
        .is_some_and(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        format!("{s} ")
    } else {
        s.to_owned()
    }
}
/// 读取有限个槽位，未提供的内容为空字符串。
fn slots(parts: &[Part]) -> [&str; 4] {
    std::array::from_fn(|i| parts.get(i).map_or("", |v| v.text.trim()))
}
/// 第三版模板保留历史定界、积分与纵式算法的排版。
pub(super) fn v3(id: u8, v: u16, parts: &[Part]) -> Parsed<String> {
    let [a, b, c, d] = slots(parts);
    Ok(match id {
        0..=7 => {
            let (mut l, mut r) = PAIRS[id as usize];
            match v {
                1 => r = ".",
                2 => l = ".",
                0 => (),
                _ => return Err(Broken),
            }
            format!("\\left{l}{a}\\right{r}")
        }
        8 => format!("\\left\\{{\\left\\{{{a}"),
        9 => format!("{a}\\right\\}}\\right\\}}"),
        10 => format!("{a}\\right\\}}\\left\\{{"),
        11 => format!("\\left\\{{{a}\\right)"),
        12 => format!("\\left({a}\\right\\}}"),
        13 => root(a, b, v == 1),
        14 => format!("\\frac{{{a}}}{{{b}}}"),
        15 | 44 => scripts(a, b),
        16 => format!("\\underline{{{a}}}"),
        17 => format!("\\overline{{{a}}}"),
        18..=20 => {
            let dir = ["leftarrow", "rightarrow", "leftrightarrow"][id as usize - 18];
            let prefix = if v == 0 { "over" } else { "under" };
            format!("\\{prefix}set{{{a}}}{{\\{dir}}}")
        }
        27 => format!("\\overbrace{{{a}}}^{{{b}}}"),
        28 => format!("\\underbrace{{{a}}}_{{{b}}}"),
        21..=26 | 29..=38 | 42 | 43 => {
            let op = match id {
                21 | 24 => "\\int",
                22 | 25 => "\\iint",
                23 | 26 => "\\iiint",
                29 | 30 => "\\sum",
                31 | 32 => "\\prod",
                33 | 34 => "\\coprod",
                35 | 36 => "\\bigcup",
                37 | 38 => "\\bigcap",
                _ if !d.is_empty() => d,
                42 => "\\int",
                _ => "\\sum",
            };
            format!("{op}{}{{{a}}}", scripts(c, b))
        }
        39 => format!("\\lim_{{{b}}}^{{{c}}}{{{a}}}"),
        40 => format!("\\overline{{{b}}}\\smash{{\\big) {a}}}"),
        41 => format!("{{{a}}}/{{{b}}}"),
        45 => format!("\\left\\langle {a}\\middle|{b}\\right\\rangle"),
        46 | 47 => {
            let dir = ["leftarrow", "rightarrow", "leftrightarrow"]
                .get(v as usize)
                .ok_or(Broken)?;
            let prefix = if id == 46 { "under" } else { "over" };
            format!("\\{prefix}{dir}{{{a}}}")
        }
        48 => format!("\\overparen{{{a}}}"),
        _ => return Err(Broken),
    })
}
/// 变体位控制方向和标签位置，作者给出的自定义箭头优先。
fn arrow(v: u16, a: &str, b: &str) -> String {
    let symbol = if !b.is_empty() {
        b
    } else if v & 2 != 0 {
        "\\leftrightharpoons"
    } else if v & 1 != 0 {
        "\\Leftrightarrow"
    } else {
        match v & 48 {
            16 => "\\leftarrow",
            32 => "\\rightarrow",
            _ => "\\leftrightarrow",
        }
    };
    if v & 12 == 8 {
        format!("\\underset{{{a}}}{{{symbol}}}")
    } else if !a.is_empty() {
        format!("\\overset{{{a}}}{{{symbol}}}")
    } else {
        symbol.to_owned()
    }
}
/// 严格验证第五版每一种变体与选项，遇到未知组合回退为图片，禁止猜测公式含义。
pub(super) fn v5(id: u8, v: u16, opt: u8, parts: &[Part]) -> Parsed<String> {
    let [a, b, c, d] = slots(parts);
    let maxopt = match id {
        0..=9 => 2,
        15..=22 => 1,
        _ => 0,
    };
    if opt > maxopt {
        return Err(Broken);
    }
    Ok(match id {
        0..=8 if v <= 3 => {
            let (l, r) = PAIRS[id as usize];
            let l = if !b.is_empty() {
                b
            } else if v & 1 != 0 {
                l
            } else {
                "."
            };
            let r = if !c.is_empty() {
                c
            } else if v & 2 != 0 {
                r
            } else {
                "."
            };
            format!("\\left{}{a}\\right{}", delimiter(l), delimiter(r))
        }
        9 if v & !0x33 == 0 => {
            let ends = ["(", ")", "[", "]"];
            format!(
                "\\left{}{a}\\right{}",
                ends[(v & 3) as usize],
                ends[(v >> 4) as usize]
            )
        }
        10 if v <= 1 => root(a, b, v == 1),
        11 if v <= 7 => {
            if v & 2 != 0 {
                format!("{{{a}}}/{{{b}}}")
            } else {
                format!("\\frac{{{a}}}{{{b}}}")
            }
        }
        12 | 13 if v <= 1 => {
            let cmd = if id == 12 { "underline" } else { "overline" };
            let bar = format!("\\{cmd}{{{a}}}");
            if v == 1 {
                format!("\\{cmd}{{{bar}}}")
            } else {
                bar
            }
        }
        14 if v <= 63 => arrow(v, a, b),
        15..=22 if v <= 511 => {
            let op = match id {
                15 if d.is_empty() => "\\int",
                16 => "\\sum",
                17 => "\\prod",
                18 => "\\coprod",
                19 => "\\bigcup",
                20 => "\\bigcap",
                _ if !d.is_empty() => d,
                _ => return Err(Broken),
            };
            format!("{op}{}{{{a}}}", scripts(c, b))
        }
        23 if v <= 1 => format!("\\lim{}{{{a}}}", scripts(b, c)),
        24 | 25 if v <= 1 => {
            let (prefix, tail) = if v == 1 {
                ("over", scripts("", b))
            } else {
                ("under", scripts(b, ""))
            };
            let name = if id == 24 { "brace" } else { "bracket" };
            format!("\\{prefix}{name}{{{a}}}{tail}")
        }
        26 if v <= 1 => {
            if v == 1 {
                format!("\\overline{{{b}}}\\smash{{\\big) {a}}}")
            } else {
                format!("\\smash{{\\big) {a}}}")
            }
        }
        27..=29 if v <= 1 => {
            let prefix = if v == 1 { "{}" } else { "" };
            format!(
                "{prefix}{}",
                scripts(if id == 28 { "" } else { a }, if id == 27 { "" } else { b })
            )
        }
        30 if v <= 3 => match v {
            1 => format!("\\left\\langle {a}\\right|"),
            2 => format!("\\left|{b}\\right\\rangle"),
            _ => format!("\\left\\langle {a}\\middle|{b}\\right\\rangle"),
        },
        31 if v <= 15 && v & 11 != 11 => {
            let side = if v & 4 != 0 { "under" } else { "over" };
            let dir = match v & 11 {
                9 => "leftharpoon",
                8 | 10 => "rightharpoon",
                3 => "leftrightarrow",
                1 => "leftarrow",
                _ => "rightarrow",
            };
            format!("\\{side}{dir}{{{a}}}")
        }
        32..=34 if v == 0 => format!(
            "\\{}{{{a}}}",
            ["widetilde", "widehat", "overparen"][id as usize - 32]
        ),
        36 if matches!(v, 2 | 4 | 6) => format!(
            "\\{}{{{a}}}",
            match v {
                6 => "xcancel",
                2 => "cancel",
                _ => "bcancel",
            }
        ),
        37 if matches!(v, 0 | 30) => format!("\\boxed{{{a}}}"),
        _ => return Err(Broken),
    })
}
