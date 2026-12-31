//! 跨格式源文档属性规范化。只保留已声明的精度和时区。
use crate::unicode::{decimal_value, is_space};
use chrono::{Datelike, NaiveDate, NaiveTime};
use regex::Regex;
use std::sync::LazyLock;

/// 清理可选文本中的边缘空白和嵌入空字符。
pub fn property_text(value: &str) -> Option<String> {
    let s = value.trim_matches(is_space).replace('\0', "");
    (!s.is_empty()).then_some(s)
}
/// 按首次出现顺序收集属性，不拆分姓名和关键词。
pub fn property_values<'a>(values: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out = vec![];
    for value in values.into_iter().filter_map(property_text) {
        if !out.contains(&value) {
            out.push(value)
        }
    }
    out
}
/// 只接收非负整数声明。
pub fn property_count(value: &str) -> Option<usize> {
    let text = value.trim_matches(is_space);
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let mut count = 0usize;
    let mut length = 0;
    for group in digits.split('_') {
        if group.is_empty() {
            return None;
        }
        for digit in group.chars() {
            length += 1;
            if length > 4300 {
                return None;
            }
            count = count
                .checked_mul(10)?
                .checked_add(decimal_value(digit)? as usize)?;
        }
    }
    (count == 0 || !text.starts_with('-')).then_some(count)
}
/// 将 PDF 日期拆解为原声明精度的 ISO 表示。
fn pdf_date(s: &str) -> Option<String> {
    static PATTERN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^D:(\d{4})(\d{2})?(\d{2})?(\d{2})?(\d{2})?(\d{2})?(?:(Z)|([+-]\d{2})'?(?:(\d{2})'?)?)?$").unwrap()
    });
    let caps = PATTERN.captures(s)?;
    let mut value = caps[1].to_owned();
    for (i, c) in ['-', '-', 'T', ':', ':'].into_iter().enumerate() {
        if let Some(part) = caps.get(i + 2) {
            value.push(c);
            value.push_str(part.as_str())
        }
    }
    if caps.get(7).is_some() {
        value.push('Z');
    } else if let Some(zone) = caps.get(8) {
        value.push_str(zone.as_str());
        value.push(':');
        value.push_str(caps.get(9).map_or("00", |v| v.as_str()));
    }
    Some(value)
}
/// 缺日的日期允许各语言的十进制数字，正常化只用于校验，返回值仍保留原声明。
fn partial_date(s: &str) -> bool {
    let (year, month) = s.split_once('-').unwrap_or((s, "01"));
    if year.chars().count() != 4 || month.chars().count() != 2 {
        return false;
    }
    let number = |part: &str| {
        part.chars()
            .try_fold(0u32, |v, c| Some(10 * v + decimal_value(c)?))
    };
    matches!(
        (number(year), number(month)),
        (Some(1..=9999), Some(1..=12))
    )
}

/// 用日历库验证完整日期和周历，周内未声明星期时仅用周一核验该周是否存在。
fn calendar_date(day: &str) -> Option<NaiveDate> {
    if !day
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'W'))
        || day.starts_with("0000")
    {
        return None;
    }
    let date = match (day.len(), day.contains('W')) {
        (7, true) => NaiveDate::parse_from_str(&format!("{day}1"), "%GW%V%u"),
        (8, true) if day.contains('-') => {
            NaiveDate::parse_from_str(&format!("{day}-1"), "%G-W%V-%u")
        }
        (8, true) => NaiveDate::parse_from_str(day, "%GW%V%u"),
        (10, true) => NaiveDate::parse_from_str(day, "%G-W%V-%u"),
        (8, false) => NaiveDate::parse_from_str(day, "%Y%m%d"),
        (10, false) => NaiveDate::parse_from_str(day, "%Y-%m-%d"),
        _ => return None,
    }
    .ok()?;
    (1..=9999).contains(&date.year()).then_some(date)
}

/// 时间和时区共用相同的精度及分隔符规则，小数只能跟在秒后。
fn clock_parts(value: &str) -> Option<([u32; 3], bool)> {
    static CLOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:[0-9]{2}|[0-9]{2}:?[0-9]{2}|(?:[0-9]{6}|[0-9]{2}:[0-9]{2}:[0-9]{2})(?:[.,][0-9]+)?)$").unwrap()
    });
    if !CLOCK.is_match(value) {
        return None;
    }
    let (time, fraction) = value.split_once(['.', ',']).unwrap_or((value, ""));
    let digits = time.replace(':', "");
    let hour = digits[..2].parse().ok()?;
    let minute = digits.get(2..4).unwrap_or("00").parse().ok()?;
    let second = digits.get(4..6).unwrap_or("00").parse().ok()?;
    Some((
        [hour, minute, second],
        fraction.bytes().take(6).all(|b| b == b'0'),
    ))
}

/// 用日历和时间类型校验日界，时区按合计偏移校验，保留缺少时分秒的原始精度。
fn valid_iso(s: &str) -> bool {
    let Some((day, time)) = s.split_once('T') else {
        return partial_date(s) || calendar_date(s).is_some();
    };
    let Some(date) = calendar_date(day) else {
        return false;
    };
    let clock = if let Some(t) = time.strip_suffix('Z') {
        t
    } else if let Some((t, z)) = time.split_once(['+', '-']) {
        let Some(([h, m, s], _)) = clock_parts(z) else {
            return false;
        };
        if h * 3600 + m * 60 + s >= 86400 {
            return false;
        }
        t
    } else {
        time
    };
    let Some(([h, m, s], whole)) = clock_parts(clock) else {
        return false;
    };
    NaiveTime::from_hms_opt(h, m, s).is_some()
        || (h == 24
            && m == 0
            && s == 0
            && whole
            && date.succ_opt().is_some_and(|d| d.year() <= 9999))
}
/// 解析失败保留可定位诊断，不用文件系统时间补造声明值。
pub fn property_date(value: &str, warnings: &mut Vec<String>) -> Option<String> {
    let original = property_text(value)?;
    let text = if original.starts_with("D:") {
        pdf_date(&original).unwrap_or(original)
    } else {
        original
    };
    if valid_iso(&text) {
        return Some(text);
    }
    warnings.push(format!(
        "Invalid declared date: {}",
        text.chars().take(120).collect::<String>()
    ));
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 完整日期、周历、日界与偏移的值和诊断必须同时对齐，非法间隔不能被吞掉。
    #[test]
    fn calendar_and_clock() {
        for s in [
            "2024-W35",
            "2024W01",
            "2024-W01-3T12:34",
            "2024W015",
            "２０２４-０３",
            "2024-02-29T24:00:00.000",
            "2024-02-29T23:59:59+08:00:30.001",
            "20240229T123456,7Z",
        ] {
            let mut warnings = vec![];
            assert_eq!(property_date(s, &mut warnings).as_deref(), Some(s), "{s}");
            assert!(warnings.is_empty());
        }
        for s in [
            "2024-W53",
            "2024- 2",
            "2024-01-01T123",
            "2024-01-01T12.45",
            "2024-01-01T12:30.25",
            "2024-01-01T12:00:00+08:",
            "2024-01-01T12:00:00+2360",
            "2024-02-29T24:00:00.01",
            "9999-12-31T24",
            "2024-02-29T12:3:45",
        ] {
            let mut warnings = vec![];
            assert!(property_date(s, &mut warnings).is_none(), "{s}");
            assert_eq!(warnings, [format!("Invalid declared date: {s}")]);
        }
        let mut warnings = vec![];
        assert_eq!(
            property_date("D:２０２４０６", &mut warnings).as_deref(),
            Some("２０２４-０６")
        );
        assert!(property_date("D:20240304050607+０８", &mut warnings).is_none());
        assert_eq!(
            warnings,
            ["Invalid declared date: 2024-03-04T05:06:07+０８:00"]
        );
    }

    /// 声明页数按非负十进制数处理，拒绝缺少数字、重叠分隔以及数值溢出。
    #[test]
    fn count_digits() {
        for (raw, count) in [("-0_0", 0), ("+１２", 12), ("٣٢", 32), (" 1_024\n", 1024)] {
            assert_eq!(property_count(raw), Some(count));
        }
        for raw in ["-1", "1.0", "1__0", "+", "_7", "⑧", "一", "7_", "1 2"] {
            assert_eq!(property_count(raw), None);
        }
        assert_eq!(property_count(&"0".repeat(4300)), Some(0));
        assert_eq!(property_count(&"0".repeat(4301)), None);
        assert_eq!(property_count(&"9".repeat(21)), None);
    }

    /// 验证声明时间精度、时区和非法日期，缺失值不创建诊断。
    #[test]
    fn declared_precision() {
        let mut warnings = vec![];
        for (src, expected) in [
            ("D:2024", "2024"),
            ("D:202402", "2024-02"),
            ("D:2024022901", "2024-02-29T01"),
            ("D:20240229010203+05'30'", "2024-02-29T01:02:03+05:30"),
            ("2024-02-29T12:34:56.1234Z", "2024-02-29T12:34:56.1234Z"),
        ] {
            assert_eq!(property_date(src, &mut warnings).as_deref(), Some(expected))
        }
        for s in [
            "D:20230229",
            "2023-13",
            "2023-3-6T16:38:0",
            "2023-03-06T16:38:0",
            "0000",
            "D:bad",
            "",
            "2021-02-29T10:00:00",
        ] {
            assert!(property_date(s, &mut warnings).is_none())
        }
        assert_eq!(
            warnings,
            [
                "Invalid declared date: 2023-02-29",
                "Invalid declared date: 2023-13",
                "Invalid declared date: 2023-3-6T16:38:0",
                "Invalid declared date: 2023-03-06T16:38:0",
                "Invalid declared date: 0000",
                "Invalid declared date: D:bad",
                "Invalid declared date: 2021-02-29T10:00:00"
            ]
        )
    }
}
