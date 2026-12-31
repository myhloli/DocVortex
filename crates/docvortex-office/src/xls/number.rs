//! BIFF 单元格显示文本与 Excel 日期纪元。只解释已有缓存值，不执行公式。
//! 与旧版相同，遇到损坏格式或无法表示的精度时显示通用数值。
use chrono::{Datelike, NaiveDate, TimeDelta};
use num_bigint::BigUint;
use regex::Regex;
use std::sync::LazyLock;
/// BIFF 内建序号，不覆盖文件中显式提供的 FORMAT。
pub fn builtin(id: u16) -> Option<&'static str> {
    Some(match id {
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 => "# ?/?",
        13 => "# ??/??",
        14 => "mm-dd-yy",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "m/d/yy h:mm",
        37 => "#,##0 ;(#,##0)",
        38 => "#,##0 ;[Red](#,##0)",
        39 => "#,##0.00;(#,##0.00)",
        40 => "#,##0.00;[Red](#,##0.00)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mmss.0",
        48 => "##0.0E+0",
        49 => "@",
        58 => "mm-dd",
        _ => return None,
    })
}
/// 输出最多十五位有效数字，指数部分至少两位。
pub fn general(value: f64) -> String {
    if value == 0. {
        return "0".into();
    }
    if !value.is_finite() {
        return value.to_string().to_lowercase();
    }
    let rounded = format!("{value:.14e}").parse::<f64>().unwrap_or(value);
    let formatted = format!("{rounded:.14e}");
    let Some((mant, exp)) = formatted.split_once('e') else {
        return formatted;
    };
    let exp = exp.parse::<i32>().unwrap_or_default();
    if !(-4..15).contains(&exp) {
        return format!(
            "{}e{exp:+03}",
            mant.trim_end_matches('0').trim_end_matches('.')
        );
    }
    if rounded.fract() == 0. {
        return format!("{rounded:.0}");
    }
    format!("{rounded:.prec$}", prec = (14 - exp) as usize)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .into()
}

#[derive(Default)]
struct Section {
    pattern: String,
    condition: Option<(String, f64)>,
}
impl Section {
    /// 识别条件、颜色和货币符号，其余方括号保留给时长或普通文本。
    fn parse(pattern: &str) -> Self {
        static COND: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(<=|>=|<>|=|<|>)([-+]?(?:\d+(?:\.\d*)?|\.\d+))$").unwrap()
        });
        let mut part = Self::default();
        let mut rest = pattern;
        while let Some((prefix, tail)) = rest.split_once('[') {
            let Some((inner, next)) = tail.split_once(']') else {
                break;
            };
            part.pattern.push_str(prefix);
            rest = next;
            let lower = inner.to_ascii_lowercase();
            if part.condition.is_none()
                && let Some(caps) = COND.captures(inner)
                && let Ok(n) = caps[2].parse()
            {
                part.condition = Some((caps[1].to_owned(), n));
            } else if let Some(currency) = inner.strip_prefix('$') {
                part.pattern
                    .push_str(currency.split('-').next().unwrap_or_default());
            } else if !matches!(
                lower.as_str(),
                "red" | "black" | "blue" | "cyan" | "magenta" | "green" | "white" | "yellow"
            ) && !lower
                .strip_prefix("color")
                .is_some_and(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit()))
            {
                part.pattern.push('[');
                part.pattern.push_str(inner);
                part.pattern.push(']');
            }
        }
        part.pattern.push_str(rest);
        part
    }
    /// 条件在符号变换之前按原始值计算。
    fn accepts(&self, v: f64) -> bool {
        self.condition
            .as_ref()
            .is_none_or(|(op, x)| match op.as_str() {
                "<" => v < *x,
                "<=" => v <= *x,
                ">" => v > *x,
                ">=" => v >= *x,
                "=" => v == *x,
                _ => v != *x,
            })
    }
}
/// 在引号、转义符和方括号之外拆分正数、负数、零、文本四段。
fn sections(code: &str) -> Option<Vec<Section>> {
    let (mut quote, mut depth, mut escape) = (false, 0u32, false);
    let mut start = 0;
    let mut parts = vec![];
    for (idx, c) in code.char_indices() {
        if escape {
            escape = false;
            continue;
        }
        if c == '"' {
            quote = !quote;
            continue;
        }
        if quote {
            continue;
        }
        match c {
            '\\' => escape = true,
            '[' => depth += 1,
            ']' => depth = depth.checked_sub(1)?,
            ';' if depth == 0 => {
                if parts.len() == 3 {
                    return None;
                }
                parts.push(Section::parse(&code[start..idx]));
                start = idx + 1
            }
            _ => (),
        }
    }
    if quote || depth != 0 || escape {
        return None;
    }
    parts.push(Section::parse(&code[start..]));
    (parts.iter().filter(|p| p.condition.is_some()).count() <= 2).then_some(parts)
}
/// 文本显示和日期识别分别使用展开后的字面值与排除字面值的格式字符。
fn views(pattern: &str) -> (String, String) {
    let mut chars = pattern.chars().peekable();
    let mut quoted = false;
    let (mut lit, mut syntax) = (String::new(), String::new());
    while let Some(c) = chars.next() {
        if c == '"' {
            quoted = !quoted;
            continue;
        }
        if !quoted
            && matches!(c, '\\' | '_' | '*')
            && let Some(ch) = chars.next()
        {
            if c == '\\' {
                lit.push(ch)
            } else if c == '_' {
                lit.push(' ')
            }
            continue;
        }
        lit.push(c);
        if !quoted {
            syntax.push(c.to_ascii_lowercase())
        }
    }
    (lit, syntax)
}
/// 文本格式引用原始值，缺少有效文本分段时原样保留。
pub fn text(value: &str, code: Option<&str>) -> String {
    if let Some(parts) = code.and_then(sections)
        && (parts.len() == 4 || parts.len() == 1 && parts[0].pattern.contains('@'))
    {
        return views(&parts.last().unwrap().pattern).0.replace('@', value);
    }
    value.into()
}
/// 处理日期、日内时间和跨日时长。1900 年的虚构闰日回退为数字。
fn serial(n: f64, s: &str, mac: bool) -> Option<String> {
    static ELAPSED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[(?:h+|m+|s+)\]").unwrap());
    if !s.contains(['y', 'd', 'h', 'm', 's']) {
        return None;
    }
    if ELAPSED.is_match(s) {
        let t = (n.abs() * 86400.).round_ties_even() as u128;
        return Some(format!(
            "{}{}:{:02}:{:02}",
            if n < 0. { "-" } else { "" },
            t / 3600,
            t % 3600 / 60,
            t % 60
        ));
    }
    let time = s.contains(['h', 's']) || s.contains("a/p") || s.contains("am/pm");
    let date = s.contains(['y', 'd']) || s.contains('m') && !time;
    if !date {
        let t = (n.rem_euclid(1.) * 86400.).round_ties_even() as i64 % 86400;
        return Some(format!(
            "{:02}:{:02}:{:02}",
            t / 3600,
            t % 3600 / 60,
            t % 60
        ));
    }
    if !mac && n.floor() == 60. || n.abs() > 4000000. {
        return Some(general(n));
    }
    let epoch = if mac {
        NaiveDate::from_ymd_opt(1904, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(1899, 12, 31)
    }?
    .and_hms_opt(0, 0, 0)?;
    let corrected = if !mac && n >= 60. { n - 1. } else { n };
    let delta = TimeDelta::days(corrected.trunc() as i64)
        + TimeDelta::microseconds((corrected.fract() * 86_400_000_000.).round_ties_even() as i64);
    let Some(d) = epoch
        .checked_add_signed(delta)
        .filter(|d| (1..=9999).contains(&d.year()))
    else {
        return Some(general(n));
    };
    Some(
        d.format(if time {
            "%Y-%m-%d %H:%M:%S"
        } else {
            "%Y-%m-%d"
        })
        .to_string(),
    )
}
/// 先取十五位十进制有效数，再按十进制半入规则量化，避免二进制浮点的末位偏差。
fn quantize(n: f64, places: usize) -> Option<u128> {
    if !n.is_finite() || places > 1024 {
        return None;
    }
    if n == 0. {
        return Some(0);
    }
    let s = format!("{n:.14e}");
    let (m, e) = s.split_once('e')?;
    let digits = m.replace('.', "").parse::<u128>().ok()?;
    let power = e.parse::<i32>().ok()? + places as i32 - 14;
    match power {
        ..=-16 => Some(0),
        -15..=-1 => {
            let denom = 10u128.pow((-power) as u32);
            Some((digits + denom / 2) / denom)
        }
        0..=13 => Some(digits * 10u128.pow(power as u32)),
        _ => None,
    }
}
/// 把十进制整数按小数位展开为整数部分和小数部分。
fn split_fixed(n: u128, places: usize) -> (String, String) {
    let mut s = format!("{n:0width$}", width = places + 1);
    let frac = s.split_off(s.len() - places);
    (s, frac)
}
/// 通过精确二进制有理数的连分数渐近分数寻找分母受限的最优近似。
fn closest(v: f64, limit: usize) -> (BigUint, BigUint) {
    let bits = v.to_bits();
    let raw = (bits >> 52) as i32;
    let exp = raw.max(1) - 1075;
    let numerator = BigUint::from((bits & ((1 << 52) - 1)) | if raw > 0 { 1 << 52 } else { 0 })
        << (exp.max(0) as usize);
    let denominator = BigUint::from(1u8) << ((-exp).max(0) as usize);
    let (mut n, mut d) = (numerator, denominator);
    let (mut a, mut b, mut c, mut e) = (
        BigUint::ZERO,
        BigUint::from(1u8),
        BigUint::from(1u8),
        BigUint::ZERO,
    );
    let max = BigUint::from(10u8).pow(limit.min(324) as u32) - 1u8;
    while d != BigUint::ZERO {
        let q = &n / &d;
        let next = &b + &q * &e;
        if next > max {
            let k = (&max - &b) / &e;
            let other = &b + &k * &e;
            if &d * (&other + &k * &e) >= &n * &e {
                return (a + k * c, other);
            }
            break;
        }
        (a, b, c, e) = (c.clone(), e, &a + &q * &c, next);
        (n, d) = (d.clone(), n % d);
    }
    (c, e)
}
/// 渲染定分母、变分母或带分数，问号占位保留前导空格。
fn fraction(n: f64, s: &str) -> Option<String> {
    static PAT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"([#0?]*)\s*([0#?]+)/([0-9#?]+)").unwrap());
    let caps = PAT.captures(s)?;
    let ip = &caps[1];
    let np = &caps[2];
    let dp = &caps[3];
    let mut whole = if ip.is_empty() {
        BigUint::ZERO
    } else {
        format!("{:.0}", n.floor()).parse().ok()?
    };
    let rem = if ip.is_empty() { n } else { n.fract() };
    let (mut num, den) = if dp.bytes().all(|b| b.is_ascii_digit()) && dp.bytes().any(|b| b != b'0')
    {
        (
            BigUint::from(quantize(rem * dp.parse::<f64>().ok()?, 0)?),
            dp.parse().ok()?,
        )
    } else {
        closest(rem, dp.len())
    };
    if num == BigUint::ZERO {
        return (whole != BigUint::ZERO).then(|| whole.to_string());
    }
    if !ip.is_empty() && num >= den {
        whole += &num / &den;
        num %= &den
    }
    let pad = |v: &BigUint, p: &str| {
        if p.contains('?') {
            format!("{v:>width$}", width = p.len())
        } else {
            format!("{v:0width$}", width = p.len())
        }
    };
    let part = format!("{}/{}", pad(&num, np), pad(&den, dp));
    Some(if whole == BigUint::ZERO {
        part
    } else {
        format!("{whole} {part}")
    })
}
/// 科学计数法支持工程记数，尾数舍入后再次检查进位。
fn scientific(n: f64, s: &str) -> Option<String> {
    static PAT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"([0#?]+)(?:\.([0#?]+))?[Ee]([+-])([0#?]+)").unwrap());
    let cap = PAT.captures(s)?;
    let int = cap[1].len() as i32;
    let places = cap.get(2).map_or(0, |v| v.len());
    let width = cap[4].len();
    let mut exp = if n == 0. {
        0
    } else {
        (n.log10().floor() as i32).div_euclid(int) * int
    };
    let mut rounded = quantize(n / 10f64.powi(exp), places)?;
    if places + int as usize <= 28 && rounded >= 10u128.pow(int as u32 + places as u32) {
        exp += int;
        rounded /= 10u128.pow(int as u32)
    }
    let (mut body, frac) = split_fixed(rounded, places);
    if places != 0 {
        body.push('.');
        body.push_str(&frac)
    }
    let sign = if exp < 0 {
        "-"
    } else if &cap[3] == "+" {
        "+"
    } else {
        ""
    };
    Some(format!("{body}E{sign}{:0width$}", exp.unsigned_abs()))
}
/// 提取数值占位符，保留问号与井号的不同空白策略。
fn placeholders(s: &str) -> String {
    s.chars().filter(|c| matches!(c, '0' | '#' | '?')).collect()
}
/// 百分数与千分位缩放先于舍入。零值、可选小数位和分组符在舍入后处理。
fn decimal(n: f64, s: &str) -> Option<String> {
    let pct = s.matches('%').count();
    let mut raw = s.replace('%', "");
    let end = raw.rfind(['0', '#', '?'])? + 1;
    let commas = if raw[end..].trim_matches([',', ' ']).is_empty() {
        raw[end..].matches(',').count()
    } else {
        0
    };
    if commas > 0 {
        raw.truncate(end)
    }
    let (int, frac) = raw.split_once('.').unwrap_or((&raw, ""));
    let (ip, fp) = (placeholders(int), placeholders(frac));
    let scaled = n * 100f64.powi(pct as i32) / 1000f64.powi(commas as i32);
    let rounded = quantize(scaled, fp.len())?;
    let (mut body, f) = split_fixed(rounded, fp.len());
    let required = ip.matches('0').count();
    if body.len() < required {
        body = "0".repeat(required - body.len()) + &body
    }
    if rounded == 0 && required == 0 && !ip.is_empty() {
        body.clear()
    }
    if int.contains(',') && !body.is_empty() {
        let digits = body.trim_start_matches('0');
        let digits = if digits.is_empty() { "0" } else { digits };
        let mut formatted = String::new();
        for (idx, c) in digits.char_indices() {
            if idx > 0 && (digits.len() - idx).is_multiple_of(3) {
                formatted.push(',')
            }
            formatted.push(c)
        }
        body = formatted
    }
    if ip.starts_with('?') && !body.is_empty() {
        body = format!("{body:>width$}", width = ip.len())
    }
    let mut len = f.len();
    let mut pad = 0;
    for (ch, digit) in fp.bytes().zip(f.bytes()).rev() {
        if ch == b'0' || digit != b'0' {
            break;
        }
        if ch == b'?' {
            pad += 1
        }
        len -= 1
    }
    if raw.contains('.') && (len > 0 || pad > 0 || fp.is_empty()) {
        body.push('.');
        body.push_str(&f[..len]);
        body.push_str(&" ".repeat(pad))
    }
    body.push_str(&"%".repeat(pct));
    Some(body)
}
/// 将格式中可计算的数字部分与前后的可见字面量分开。
fn render(s: &str, value: f64, auto_minus: bool) -> Option<String> {
    if let Some(start) = s.to_ascii_lowercase().find("general") {
        let n = if auto_minus { value } else { value.abs() };
        return Some(format!("{}{}{}", &s[..start], general(n), &s[start + 7..]));
    }
    let placeholders = ['0', '#', '?', '@'];
    let Some(mut start) = s.find(placeholders) else {
        return Some(s.to_owned());
    };
    let mut end = s.rfind(placeholders)? + 1;
    let numeric = b"0123456789#?.,%Ee+-/";
    while start > 0 && numeric.contains(&s.as_bytes()[start - 1]) {
        start -= 1
    }
    while end < s.len() && numeric.contains(&s.as_bytes()[end]) {
        end += 1
    }
    let core = &s[start..end];
    let n = value.abs();
    let body = if !core.contains(['0', '#', '?']) {
        String::new()
    } else if core.contains(['e', 'E'])
        && let Some(body) = scientific(n, core)
    {
        body
    } else if core.contains('/') {
        fraction(n, core).unwrap_or_else(|| general(n))
    } else {
        decimal(n, core)?
    };
    let sign = if !body.is_empty() && auto_minus && value < 0. {
        "-"
    } else {
        ""
    };
    Some(format!("{}{sign}{body}{}", &s[..start], &s[end..]))
}
/// 正负、零值和带条件分段采用各自的负号规则。
pub fn number(value: f64, code: Option<&str>, mac: bool) -> String {
    let Some(parts) = code
        .filter(|c| *c != "@" && value.is_finite())
        .and_then(sections)
    else {
        return general(value);
    };
    let numeric = &parts[..parts.len().min(3)];
    let (p, n, auto) = if numeric.iter().any(|s| s.condition.is_some()) {
        let Some(p) = numeric.iter().find(|p| p.accepts(value)) else {
            return general(value);
        };
        (p, value, true)
    } else if numeric.len() == 1 {
        (&numeric[0], value, true)
    } else if value < 0. {
        (&numeric[1], value.abs(), false)
    } else if value == 0. && numeric.len() == 3 {
        (&numeric[2], value, false)
    } else {
        (&numeric[0], value, false)
    };
    let pattern = Section::parse(&p.pattern);
    let (lit, syntax) = views(&pattern.pattern);
    serial(n, &syntax, mac)
        .or_else(|| render(&lit, n, auto))
        .unwrap_or_else(|| general(value))
}
