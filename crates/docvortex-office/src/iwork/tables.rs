//! Numbers 缓存值和共享图表。使用十进制有效数字格式化货币，避免转为二进制浮点丢失尾数。
use super::*;
use chrono::{Datelike, NaiveDate, TimeDelta, Timelike};
use docvortex_common::unicode::repr;
use num_bigint::BigUint;
use std::fmt::Write;

/// 按 Unix 时间戳以外的 Apple 纪元加秒。微秒按最接近的偶数舍入，午夜只输出日期。
fn date(value: f64) -> Option<String> {
    let origin = NaiveDate::from_ymd_opt(2001, 1, 1)?.and_hms_opt(0, 0, 0)?;
    let secs = value.trunc() as i64;
    let micros = (value.fract() * 1_000_000.).round_ties_even() as i64;
    let dt = origin
        .checked_add_signed(TimeDelta::try_seconds(secs)?)?
        .checked_add_signed(TimeDelta::microseconds(micros))?;
    if !(1..=9999).contains(&dt.year()) {
        return None;
    }
    let mut s = dt.date().to_string();
    if dt.time().num_seconds_from_midnight() != 0 || dt.nanosecond() != 0 {
        let _ = write!(s, " {}", dt.format("%H:%M:%S"));
        if dt.nanosecond() != 0 {
            let _ = write!(s, ".{:06}", dt.nanosecond() / 1000);
        }
    }
    Some(s)
}
/// 直接缩放十进制系数，按指定小数位对绝对值四舍五入；巨大指数保持科学计数法。
fn decimal(input: &str, unit: &str, places: Option<usize>) -> Option<String> {
    let raw = input.strip_prefix('-').unwrap_or(input);
    let (base, exp) = raw.split_once(['e', 'E']).unwrap_or((raw, "0"));
    let (integer, frac) = base.split_once('.').unwrap_or((base, ""));
    let mut exponent = exp
        .parse::<i32>()
        .ok()?
        .checked_sub(frac.len() as i32)?
        .checked_add(if unit == "%" { 2 } else { 0 })?;
    let mut coeff = format!("{integer}{frac}")
        .trim_start_matches('0')
        .to_owned();
    if coeff.is_empty() {
        coeff.push('0')
    }
    let adjusted = exponent.checked_add(coeff.len() as i32 - 1)?;
    let mut shown = if input.starts_with('-') {
        String::from("-")
    } else {
        String::new()
    };
    if !(-64..=64).contains(&adjusted) {
        shown.push_str(&coeff[..1]);
        if coeff.len() > 1 {
            shown.push('.');
            shown.push_str(&coeff[1..]);
        }
        let _ = write!(shown, "E{adjusted:+}");
    } else {
        if let Some(digits) = places {
            let shift = exponent + digits as i32;
            if shift < 0 {
                let cut = coeff.len() as i32 + shift;
                coeff = if cut < 0 {
                    "0".into()
                } else {
                    let (kept, removed) = coeff.split_at(cut as usize);
                    let num = if kept.is_empty() {
                        BigUint::default()
                    } else {
                        kept.parse::<BigUint>().ok()?
                    };
                    (num + u32::from(removed.as_bytes()[0] >= b'5')).to_string()
                }
            } else if coeff != "0" {
                coeff.extend(std::iter::repeat_n('0', shift as usize))
            }
            exponent = -(digits as i32)
        } else if coeff == "0" {
            exponent = 0
        } else {
            let tail = coeff.len() - coeff.trim_end_matches('0').len();
            exponent += tail as i32;
            coeff.truncate(coeff.len() - tail)
        }
        let point = coeff.len() as i32 + exponent;
        if point <= 0 {
            shown.push_str("0.");
            shown.extend(std::iter::repeat_n('0', (-point) as usize));
            shown.push_str(&coeff);
        } else if exponent < 0 {
            let (a, b) = coeff.split_at(point as usize);
            shown.push_str(a);
            shown.push('.');
            shown.push_str(b)
        } else {
            shown.push_str(&coeff);
            shown.extend(std::iter::repeat_n('0', exponent as usize))
        }
    }
    if !unit.is_empty() {
        if unit != "%" {
            shown.push(' ')
        }
        shown.push_str(unit)
    }
    Some(shown)
}
/// 类型化缓存已在索引端分成普通文本、秒数与十进制格式三类。
fn display(cell: &Value) -> Option<String> {
    let unit = string(&cell[3]);
    let digits = cell[4].as_u64().filter(|v| *v <= 15).map(|v| v as usize);
    if unit == "date" {
        date(cell[2].as_f64()?)
    } else if unit.is_empty() && digits.is_none() {
        Some(string(&cell[2]).into())
    } else {
        decimal(string(&cell[2]), unit, digits)
    }
}
/// 读取内部索引的零基坐标。无效的负坐标不能投影为原点。
fn pos(v: &Value) -> usize {
    v.as_u64().map_or(usize::MAX, |x| x as usize)
}
/// 以实际有内容的右下角为界裁剪，同时保留跨过隐藏行列的合并区域。
fn table_html(table: &Value, diagnostics: &mut Vec<Diagnostic>) -> Result<String> {
    let rows = pos(&table["rows"]);
    let cols = pos(&table["columns"]);
    let slots = rows
        .checked_mul(cols)
        .filter(|&n| n <= crate::ole::MAX_GRID_SLOTS)
        .ok_or_else(|| limit("iWork table exceeds the grid limit"))?;
    let hidden_r = values(&table["hidden_rows"])
        .iter()
        .map(pos)
        .collect::<HashSet<_>>();
    let hidden_c = values(&table["hidden_columns"])
        .iter()
        .map(pos)
        .collect::<HashSet<_>>();
    let mut cells = HashMap::new();
    let (mut bottom, mut right) = (0, 0);
    for cell in values(&table["cells"]) {
        let (r, c) = (pos(&cell[0]), pos(&cell[1]));
        if r >= rows || c >= cols {
            return Err(failed("Invalid iWork cell coordinates"));
        }
        if hidden_r.contains(&r) || hidden_c.contains(&c) {
            continue;
        }
        let Some(text) = display(cell) else {
            report(
                diagnostics,
                "iwork_invalid_date",
                format!("Invalid date in {} at ({r}, {c})", string(&table["name"])),
            );
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let content = split_lines(&escape_html(&text, true))
            .collect::<Vec<_>>()
            .join("<br>");
        cells.insert((r, c), content);
        bottom = bottom.max(r + 1);
        right = right.max(c + 1)
    }
    if cells.is_empty() {
        return Ok(String::new());
    }
    let mut spans = HashMap::new();
    let merges = values(&table["merges"]);
    let mut cover = vec![false; if merges.is_empty() { 0 } else { slots }];
    for item in merges {
        let [r, c, h, w] = [0, 1, 2, 3].map(|k| pos(&item[k]));
        if h == 0 || w == 0 || r >= rows || c >= cols || h > rows - r || w > cols - c {
            return Err(failed("Invalid iWork merged cell range"));
        }
        if hidden_r.contains(&r) || hidden_c.contains(&c) {
            continue;
        }
        for i in r..r + h {
            let start = i * cols + c;
            let area = &mut cover[start..start + w];
            if area.contains(&true) {
                return Err(failed("Overlapping iWork merged cells"));
            }
            area.fill(true)
        }
        let height = (r..r + h).filter(|v| !hidden_r.contains(v)).count();
        let width = (c..c + w).filter(|v| !hidden_c.contains(v)).count();
        spans.insert((r, c), (height, width));
        bottom = bottom.max(r + h);
        right = right.max(c + w)
    }
    let mut out = String::from("<table>");
    let (hr, hc) = (pos(&table["header_rows"]), pos(&table["header_columns"]));
    for r in 0..bottom {
        if hidden_r.contains(&r) {
            continue;
        }
        out.push_str("<tr>");
        for c in 0..right {
            if hidden_c.contains(&c) {
                continue;
            }
            let span = spans.get(&(r, c));
            if span.is_none() && !cover.is_empty() && cover[r * cols + c] {
                continue;
            }
            let tag = if r < hr || c < hc { "th" } else { "td" };
            let _ = write!(out, "<{tag}");
            if let Some(&(h, w)) = span {
                if h > 1 {
                    let _ = write!(out, r#" rowspan="{h}""#);
                }
                if w > 1 {
                    let _ = write!(out, r#" colspan="{w}""#);
                }
            }
            let text = cells.get(&(r, c)).map_or("", String::as_str);
            let _ = write!(out, ">{text}</{tag}>");
        }
        out.push_str("</tr>")
    }
    out.push_str("</table>");
    Ok(out)
}
/// 区分没有数据的正常表、部分可读表、旧版表和完全损坏的表。
pub(super) fn blocks(table: &Value, diagnostics: &mut Vec<Diagnostic>) -> Result<Blocks> {
    let name = string(&table["name"]);
    let problem = string(&table["problem"]);
    if !problem.is_empty() {
        let message = format!("Cannot decode iWork table {}: {problem}", repr(name));
        if values(&table["cells"]).is_empty() {
            let code = if problem.contains("no version-5 cell storage") {
                "file_type_unsupported"
            } else {
                "open_failed"
            };
            return Err(DocumentError::new(code, message, None));
        }
        report(diagnostics, "iwork_incomplete_table", message)
    }
    if let Some(count) = table["unresolved"].as_u64().filter(|v| *v > 0) {
        report(
            diagnostics,
            "iwork_uncached_value",
            format!("Unavailable cell values in {}: {count}", repr(name)),
        )
    }
    let content = table_html(table, diagnostics)?;
    if content.is_empty() {
        return Ok(vec![]);
    }
    let mut blocks = vec![];
    if !name.is_empty() && table["show_name"] == true {
        blocks.push(json!({"type":"table_caption","content":text_spans(name,&[])}));
    }
    blocks.push(json!({"type":"table","content":content}));
    Ok(blocks)
}
/// 共享图表保留行列标签，列名与数据均按文本转义。
pub(super) fn chart(chart: &Value) -> Option<Value> {
    let rows = values(&chart["rows"]);
    if rows.is_empty() {
        return None;
    }
    let cols = values(&chart["columns"]);
    let labels = values(&chart["labels"]);
    let mut s = String::from("<table>");
    if !cols.is_empty() {
        s.push_str("<tr>");
        if !labels.is_empty() {
            s.push_str("<th></th>")
        }
        for col in cols {
            let _ = write!(s, "<th>{}</th>", escape_html(string(col), true));
        }
        s.push_str("</tr>")
    }
    for (i, row) in rows.iter().enumerate() {
        s.push_str("<tr>");
        if !labels.is_empty() {
            let _ = write!(
                s,
                "<th>{}</th>",
                escape_html(labels.get(i).map_or("", string), true)
            );
        }
        for cell in values(row) {
            let _ = write!(s, "<td>{}</td>", escape_html(string(cell), true));
        }
        s.push_str("</tr>")
    }
    s.push_str("</table>");
    Some(json!({"type":"chart","content":s}))
}
