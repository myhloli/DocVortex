//! 稀疏工作簿。行列从零开始，合并区域使用闭区间，读取时不按声明范围铺满内存。
mod projector;
mod regions;
use chrono::{Datelike, NaiveDate, TimeDelta, Timelike};
use docvortex_common::assets::escape_html;
pub(crate) use projector::*;
use std::collections::BTreeMap;

pub type Position = (i64, i64);
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Range {
    pub top: i64,
    pub left: i64,
    pub bottom: i64,
    pub right: i64,
}
impl Range {
    /// 闭区间的总面积，整数溢出按超出预算处理。
    pub fn area(self) -> usize {
        let w = self.right.saturating_sub(self.left).saturating_add(1);
        let h = self.bottom.saturating_sub(self.top).saturating_add(1);
        (w as usize).saturating_mul(h as usize)
    }
    /// 验证坐标是否属于合并区域。
    pub fn contains(self, (r, c): Position) -> bool {
        (self.top..=self.bottom).contains(&r) && (self.left..=self.right).contains(&c)
    }
}
/// 将 A1 绝对或相对地址转成从零开始的坐标。
pub fn address(s: &str) -> Option<Position> {
    let (r, c) = parse_address(s)?;
    (r < 1048576 && c < 16384).then_some((r, c))
}
/// 图表工作簿只读引用允许指向表格外的空单元；合并和真实表格坐标仍需二次验证。
fn parse_address(s: &str) -> Option<Position> {
    let s = s.strip_prefix('$').unwrap_or(s);
    let n = s.bytes().take_while(u8::is_ascii_alphabetic).count();
    if !(1..=3).contains(&n) {
        return None;
    }
    let col = s[..n].bytes().fold(0i64, |v, b| {
        v * 26 + i64::from(b.to_ascii_uppercase() - b'A' + 1)
    });
    let s = s[n..].strip_prefix('$').unwrap_or(&s[n..]);
    if s.len() > 7 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let row = s.parse::<i64>().ok()?;
    (row > 0).then_some((row - 1, col - 1))
}
/// 合并区域必须从左上到右下，不扩展整列或整行表达式。
pub fn range(s: &str) -> Option<Range> {
    let bounds = parse_bounds(s)?;
    (bounds.bottom < 1048576 && bounds.right < 16384).then_some(bounds)
}
/// 基础语法只验证范围方向，具体行列上限由调用路径决定。
fn parse_bounds(s: &str) -> Option<Range> {
    let (a, b) = s.split_once(':').unwrap_or((s, s));
    let (top, left) = parse_address(a)?;
    let (bottom, right) = parse_address(b)?;
    (top <= bottom && left <= right).then_some(Range {
        top,
        left,
        bottom,
        right,
    })
}
/// 从最后一处工作表分隔符取出范围，保留工作表名称中转义的单引号。
pub fn reference(s: &str) -> Option<(String, Range)> {
    let (name, bounds) = reference_parts(s)?;
    Some((name.replace("''", "'"), bounds))
}
/// 表内图表使用原版工作表范围规则，比较时保留公式中的转义引号。
pub(crate) fn reference_parts(s: &str) -> Option<(&str, Range)> {
    let s = s.trim();
    let s = s.strip_prefix('=').unwrap_or(s);
    let (name, coords) = s.rsplit_once('!')?;
    let name = if let Some(rest) = name.strip_prefix('\'') {
        rest.strip_suffix('\'')?
    } else {
        name
    };
    if name.is_empty() {
        return None;
    }
    Some((name, parse_bounds(coords)?))
}

#[derive(Debug, Clone, Default)]
pub struct Cell {
    pub value: Option<String>,
    pub html: Option<String>,
    pub link: Option<String>,
    pub number: Option<f64>,
    pub date: bool,
}
impl Cell {
    /// 建立有值的纯文本单元格，空字符串和缺少单元格严格区分。
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            value: Some(text.into()),
            ..Default::default()
        }
    }
    /// 图表显示值按浮点、日期和字符串分别处理，避免误转形似日期的字符串。
    pub fn chart_value(&self, date: Option<bool>) -> String {
        let text = self.value.as_deref().unwrap_or_default();
        if self.date && date.is_some() {
            return text.strip_suffix(" 00:00:00").unwrap_or(text).to_owned();
        }
        if let Some(num) = self.number {
            if let Some(mac) = date
                && let Some(s) = date_serial(num, mac, true, false)
            {
                return s;
            }
            if num.fract() == 0. {
                return if num == 0. {
                    "0".into()
                } else {
                    format!("{num:.0}")
                };
            }
        }
        text.to_owned()
    }
}
#[derive(Debug, Default)]
pub struct Sheet {
    pub title: String,
    pub part: String,
    pub hidden: bool,
    pub cells: BTreeMap<Position, Cell>,
    pub merges: Vec<Range>,
}
#[derive(Default)]
pub struct Book {
    pub sheets: Vec<Sheet>,
}
impl Book {
    /// 只接受同一行或同一列的序列，不执行工作簿中的运算公式。
    pub fn vector(&self, formula: &str, date: Option<bool>) -> Option<Vec<String>> {
        let (name, r) = reference(formula)?;
        if r.area() > crate::ole::MAX_GRID_SLOTS || r.left != r.right && r.top != r.bottom {
            return None;
        }
        let sheet = self.sheets.iter().find(|s| s.title == name)?;
        let mut items = Vec::with_capacity(r.area());
        for row in r.top..=r.bottom {
            for col in r.left..=r.right {
                items.push(
                    sheet
                        .cells
                        .get(&(row, col))
                        .map_or_else(String::new, |c| c.chart_value(date)),
                )
            }
        }
        Some(items)
    }
}
/// 使用 Excel 的 1900 闰年兼容规则与 1904 纪元，时间精度与原读取器相同。
pub fn date_serial(value: f64, mac: bool, omit_midnight: bool, duration: bool) -> Option<String> {
    if !value.is_finite() || value.abs() > 1e9 {
        return None;
    }
    let mut days = value.floor() as i64;
    let ms = ((value - days as f64) * 86_400_000.).round_ties_even() as i64;
    if !mac && !duration && value > 0. && value < 60. {
        days += 1
    }
    let epoch = if mac {
        NaiveDate::from_ymd_opt(1904, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(1899, 12, 30)?
    };
    let delta = TimeDelta::try_days(days)?.checked_add(&TimeDelta::milliseconds(ms))?;
    let time = if duration {
        chrono::NaiveTime::MIN + TimeDelta::milliseconds(ms)
    } else {
        epoch
            .and_hms_opt(0, 0, 0)?
            .checked_add_signed(delta)?
            .time()
    };
    let suffix = if time.nanosecond() > 0 {
        format!(".{:06}", time.nanosecond() / 1000)
    } else {
        String::new()
    };
    if duration {
        let n = days + ms / 86_400_000;
        let prefix = match n {
            0 => String::new(),
            -1 | 1 => format!("{n} day, "),
            _ => format!("{n} days, "),
        };
        return Some(format!(
            "{prefix}{}:{:02}:{:02}{suffix}",
            time.hour(),
            time.minute(),
            time.second()
        ));
    }
    let time_only = (0.0..1.).contains(&value) && ms < 86_400_000;
    let ts = format!("{}{suffix}", time.format("%H:%M:%S"));
    if time_only {
        return Some(ts);
    }
    let date = epoch
        .and_hms_opt(0, 0, 0)?
        .checked_add_signed(delta)?
        .date();
    if !(1..=9999).contains(&date.year()) {
        return None;
    }
    Some(if omit_midnight && time == chrono::NaiveTime::MIN {
        date.to_string()
    } else {
        format!("{date} {ts}")
    })
}
/// 单元格的纯文本只在变为富文本或链接时提前转义。
pub fn line_html(s: &str) -> String {
    escape_html(&crate::rich::newline(s), true).replace('\n', "<br>")
}

#[derive(Default, Clone, Copy, PartialEq)]
pub(crate) struct Font {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub underline: bool,
    pub sup: bool,
    pub sub: bool,
}
impl Font {
    /// 电子表格的内联样式嵌套次序和可见空格规则对两种 Excel 格式一致。
    pub fn wrap(self, mut h: String) -> String {
        if h.is_empty() {
            return h;
        }
        if self.strike || self.underline {
            h = h.replace(' ', "&nbsp;")
        }
        for (flag, tag) in [
            (self.sup, "sup"),
            (self.sub, "sub"),
            (self.strike, "s"),
            (self.underline, "u"),
            (self.italic, "em"),
            (self.bold, "strong"),
        ] {
            if flag {
                h = format!("<{tag}>{h}</{tag}>")
            }
        }
        h
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 覆盖边界列、跨纪元和闰年兼容。
    #[test]
    fn excel() {
        assert_eq!(address("$XFD$1048576"), Some((1048575, 16383)));
        assert!(range("B2:A2").is_none());
        assert!(range("$A$1:XFE2").is_none());
        for v in [59., 60.] {
            assert_eq!(
                date_serial(v, false, true, false).as_deref(),
                Some("1900-02-28")
            )
        }
        assert_eq!(
            date_serial(0.5, false, true, false).as_deref(),
            Some("12:00:00")
        );
        assert_eq!(
            date_serial(1., true, true, false).as_deref(),
            Some("1904-01-02")
        );
    }
}
