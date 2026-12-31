//! 基线的 Unicode 16.0 字符分类，用于文本边界、可见字符和 PDF 证据。
//! 每条记录依次存小端区间起始码点、两个 ASCII 类别码、属性位和组合类。
const UCD: &[u8] = include_bytes!("../../../resources/unicode/ucd-16.0.0.bin");

/// 同类连续区间只保留起点，查找不受操作系统字符表版本影响。
fn record(ch: char) -> &'static [u8; 8] {
    let entries = UCD.as_chunks::<8>().0;
    let k =
        entries.partition_point(|e| u32::from_le_bytes(e[..4].try_into().unwrap()) <= ch as u32);
    &entries[k - 1]
}
/// 返回两个字母的 Unicode 通用类别。
pub fn category(c: char) -> &'static str {
    std::str::from_utf8(&record(c)[4..6]).expect("ASCII category")
}
/// 返回 Unicode 规范组合类，无组合关系时为零。
pub fn combining(c: char) -> u8 {
    record(c)[7]
}
/// 文字类别包括大小写、标题、修饰及其它字母。
pub fn is_alpha(c: char) -> bool {
    record(c)[6] & 1 != 0
}
/// 识别十进制和附加数字字符，包含上标数字。
pub fn is_digit(c: char) -> bool {
    record(c)[6] & 2 != 0
}
/// 判定小写字母，含 Unicode 的其他小写属性。
pub fn is_lower(c: char) -> bool {
    record(c)[6] & 4 != 0
}
/// 判定大写字母。
pub fn is_upper(c: char) -> bool {
    record(c)[6] & 8 != 0
}
/// 兼容原版字符串的分隔控制符空白判定。
pub fn is_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{1c}'..='\u{1f}')
}
/// 判断数字、分数和有数值的文字。
pub fn is_numeric(c: char) -> bool {
    record(c)[6] & 32 != 0
}
/// 判断可直接显示在错误说明内的字符。
pub fn is_printable(c: char) -> bool {
    record(c)[6] & 64 != 0
}
/// 十进制数字字符，不包括分数和罗马数字。
pub fn is_decimal(c: char) -> bool {
    record(c)[6] & 128 != 0
}
/// Unicode 十进制字符按零至九连续排布，相邻的多套数字通过取余区分。
pub fn decimal_value(c: char) -> Option<u32> {
    if c.is_ascii() {
        return c.to_digit(10);
    }
    if !is_decimal(c) {
        return None;
    }
    let mut code = c as u32;
    while code > 0 && char::from_u32(code - 1).is_some_and(is_decimal) {
        code -= 1
    }
    Some((c as u32 - code) % 10)
}

/// 在错误消息中保留输入的引号、控制字符和空白，避免误报已整理的表达式。
pub fn repr(raw: &str) -> String {
    let quote = if raw.contains('\'') && !raw.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut text = String::from(quote);
    for c in raw.chars() {
        match c {
            '\n' => text.push_str("\\n"),
            '\t' => text.push_str("\\t"),
            '\r' => text.push_str("\\r"),
            _ if c == quote || c == '\\' => {
                text.push('\\');
                text.push(c);
            }
            _ if c.is_control() || c != ' ' && c.is_whitespace() => {
                if (c as u32) <= 255 {
                    text.push_str(&format!("\\x{:02x}", c as u32));
                } else {
                    text.push_str(&format!("\\u{:04x}", c as u32));
                }
            }
            _ => text.push(c),
        }
    }
    text.push(quote);
    text
}
/// 在 Unicode 16 的有序端点表中判定名称是否包含希腊或数学标识。
pub fn has_math_name(c: char) -> bool {
    const DATA: &[u8] = include_bytes!("../../../resources/unicode/math-names-16.0.0.bin");
    DATA.as_chunks::<4>()
        .0
        .partition_point(|v| u32::from_le_bytes(*v) <= c as u32)
        % 2
        != 0
}
/// 判断 Unicode 16 定义的东亚宽度是否为宽或全角。
pub fn is_wide(c: char) -> bool {
    const DATA: &[u8] = include_bytes!("../../../resources/unicode/wide-16.0.0.bin");
    DATA.as_chunks::<4>()
        .0
        .partition_point(|v| u32::from_le_bytes(*v) <= c as u32)
        % 2
        != 0
}
