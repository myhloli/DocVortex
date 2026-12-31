//! CSV 和 TSV 使用相同的严格读取器，按完整逻辑记录判定分隔符和表头。
use crate::RawPages;
use docvortex_common::encoding::{decode_gb18030, decode_windows_1252, strict_utf8, strict_utf16};
use docvortex_schema::{Result, invalid};
use icu_casemap::CaseMapper;
use regex::Regex;
use serde_json::json;
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

const DELIMITERS: [char; 4] = [',', ';', '\t', '|'];
const FIELD_LIMIT: usize = 131_072;
pub const MAX_CSV_BYTES: usize = 200 * 1024 * 1024;
pub const MAX_CSV_ROWS: usize = 1_048_576;
pub const MAX_CSV_COLUMNS: usize = 16_384;
pub const MAX_CSV_GRID_SLOTS: usize = 250_000;
pub const MAX_CSV_RENDERED_BYTES: usize = 256 * 1024 * 1024;

#[derive(Clone, Copy, Debug)]
pub struct CsvLimits {
    pub max_bytes: usize,
    pub max_rows: usize,
    pub max_columns: usize,
    pub max_grid_slots: usize,
    pub max_rendered_bytes: usize,
}
impl Default for CsvLimits {
    /// 采用原版对输入、矩形网格和最终 HTML 的独立上限。
    fn default() -> Self {
        Self {
            max_bytes: MAX_CSV_BYTES,
            max_rows: MAX_CSV_ROWS,
            max_columns: MAX_CSV_COLUMNS,
            max_grid_slots: MAX_CSV_GRID_SLOTS,
            max_rendered_bytes: MAX_CSV_RENDERED_BYTES,
        }
    }
}

/// 排除 HTML 无法保留的控制字符，换行和制表符可以保留。
fn forbidden(c: char) -> bool {
    c.is_ascii_control() && !matches!(c, '\n' | '\r' | '\t')
}
/// 使用锁定版字符异常模式计算候选文本质量，无匹配时优先 Windows-1252。
fn badness(s: &str) -> usize {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(include_str!("../../../resources/unicode/badness.regex")).expect("ftfy rules")
    });
    RE.find_iter(s).count() + 10 * s.chars().filter(|c| forbidden(*c)).count()
}

/// BOM 优先，所有候选均要求无替换字符地解码。
fn decode(bytes: &[u8]) -> Result<Cow<'_, str>> {
    if bytes.starts_with(b"\xff\xfe\0\0") || bytes.starts_with(b"\0\0\xfe\xff") {
        return Err(invalid("Unsupported CSV encoding: UTF-32"));
    }
    if let Some(s) = bytes.strip_prefix(b"\xef\xbb\xbf") {
        return strict_utf8(s).map(Cow::Borrowed);
    }
    if bytes.starts_with(b"\xff\xfe") || bytes.starts_with(b"\xfe\xff") {
        return strict_utf16(bytes).map(Cow::Owned);
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return Ok(Cow::Borrowed(s));
    }
    let gb = decode_gb18030(bytes);
    let western = decode_windows_1252(bytes);
    match (gb, western) {
        (Some(a), Some(b)) => Ok(if badness(&a) < badness(&b) { a } else { b }),
        (Some(a), None) | (None, Some(a)) => Ok(a),
        _ => Err(invalid(
            "Unsupported CSV encoding; expected UTF-8, UTF-16, GB18030, or Windows-1252",
        )),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Start,
    Bare,
    Quoted,
    Closed,
}

/// 同一状态机用于嗅探和实际解析。嗅探只统计列数，正文仅在处理双引号转义时分配新字符串。
fn scan<'a>(
    s: &'a str,
    sep: char,
    sample: bool,
    max_columns: usize,
    mut row: impl FnMut(usize, Vec<Cow<'a, str>>) -> Result<()>,
) -> Result<()> {
    use State::*;
    let mut state = Start;
    let mut line = 1;
    let mut start = 0;
    let mut chars = 0;
    let mut width = 0;
    let mut count = 0;
    let mut fields = Vec::new();
    let mut escaped = false;
    let mut iter = s.char_indices().peekable();
    let mut last_line = 1;
    loop {
        let current = iter.next();
        let (pos, c) = current.unwrap_or((s.len(), '\0'));
        let eof = current.is_none();
        let error = |n, msg: &str| invalid(format!("Malformed CSV near physical line {n}: {msg}"));
        if eof {
            if state == Quoted {
                return Err(error(last_line, "unexpected end of data"));
            }
            if width == 0 && state == Start {
                break;
            }
        }
        let crlf = c == '\r' && iter.peek().is_some_and(|(_, c)| *c == '\n');
        if crlf {
            iter.next();
        }
        let next = pos + c.len_utf8() + usize::from(crlf);
        let newline = matches!(c, '\r' | '\n');
        last_line = line;
        if newline {
            line += 1;
        }
        if eof || (state != Quoted && (newline || c == sep)) {
            width += 1;
            if !sample && width <= max_columns {
                let raw = if state == Closed {
                    &s[start + 1..pos - 1]
                } else {
                    &s[start..pos]
                };
                fields.push(if escaped {
                    Cow::Owned(raw.replace("\"\"", "\""))
                } else {
                    Cow::Borrowed(raw)
                });
            }
            if newline || eof {
                row(width, std::mem::take(&mut fields))?;
                count += 1;
                if eof || (sample && count == 20) {
                    break;
                }
                width = 0;
            }
            state = Start;
            chars = 0;
            escaped = false;
            start = next;
            continue;
        }
        match (state, c) {
            (Start, '"') => {
                state = Quoted;
                continue;
            }
            (Quoted, '"') => {
                state = Closed;
                continue;
            }
            (Closed, '"') => {
                state = Quoted;
                escaped = true;
            }
            (Closed, _) => return Err(error(last_line, &format!("'{sep}' expected after '\"'"))),
            (Start, _) => state = Bare,
            _ => {}
        }
        chars += 1 + usize::from(crlf);
        if chars > FIELD_LIMIT {
            return Err(error(
                last_line,
                &format!("field larger than field limit ({FIELD_LIMIT})"),
            ));
        }
    }
    Ok(())
}

/// 等频时以更宽的记录作为众数，空记录按单列计算。
fn mode(widths: impl Iterator<Item = usize>) -> (usize, usize) {
    let mut counts = HashMap::new();
    for width in widths {
        *counts.entry(width).or_insert(0usize) += 1;
    }
    counts
        .into_iter()
        .map(|(width, n)| (n, width))
        .max()
        .unwrap_or_default()
}

/// Excel 首行声明优先，其余情况先比较频次，再处理 TSV 偏好、宽度和候选顺序。
fn dialect(s: &str, prefer_tab: bool) -> (&str, char) {
    if s.get(..4).is_some_and(|p| p.eq_ignore_ascii_case("sep="))
        && let Some(&d) = s.as_bytes().get(4)
        && DELIMITERS.contains(&(d as char))
    {
        let tail = &s[5..];
        if tail.is_empty() {
            return ("", d as char);
        }
        if let Some(text) = tail
            .strip_prefix("\r\n")
            .or_else(|| tail.strip_prefix(['\r', '\n']))
        {
            return (text, d as char);
        }
    }
    let mut best = (0, false, 0);
    let mut sep = ',';
    for delimiter in DELIMITERS {
        let mut widths = Vec::with_capacity(20);
        if scan(s, delimiter, true, 0, |n, _| {
            widths.push(n);
            Ok(())
        })
        .is_err()
        {
            continue;
        }
        let (n, width) = mode(widths.into_iter());
        let score = (n, prefer_tab && delimiter == '\t', width);
        if width >= 2 && score > best {
            best = score;
            sep = delimiter;
        }
    }
    (s, sep)
}

type Row<'a> = Vec<Cow<'a, str>>;
/// 预算按补齐后的最大网格累计，不在异常发生后读取后续记录。
fn rows(s: &str, sep: char, limits: CsvLimits) -> Result<(Vec<Row<'_>>, usize)> {
    let mut result = Vec::new();
    let mut max = 0;
    scan(s, sep, false, limits.max_columns, |width, values| {
        let n = result.len() + 1;
        max = max.max(width);
        if n > limits.max_rows {
            return Err(invalid(format!("CSV exceeds max_rows={}", limits.max_rows)));
        }
        if max > limits.max_columns {
            return Err(invalid(format!(
                "CSV exceeds max_columns={}",
                limits.max_columns
            )));
        }
        if n > limits.max_grid_slots / max {
            return Err(invalid(format!(
                "CSV exceeds max_grid_slots={}",
                limits.max_grid_slots
            )));
        }
        result.push(values);
        Ok(())
    })?;
    Ok((result, max))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Number,
    Boolean,
    Date,
    Text,
}

/// 只为标题投票判断类型，正文中的前导零、百分号和两端空格保持原样。
fn kind(value: &str) -> Option<Kind> {
    static DATE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:\d{1,4}[-/.]\d{1,2}[-/.]\d{1,4}(?:[ T]\d{1,2}:\d{2}(?::\d{2})?(?:\.\d+)?Z?)?|\d{1,2}:\d{2}(?::\d{2})?(?:\.\d+)?Z?)$").unwrap()
    });
    let s = value.trim();
    if s.is_empty() {
        return None;
    }
    if s.as_bytes().iter().any(u8::is_ascii_digit) {
        let n = s.strip_suffix('%').unwrap_or(s);
        if n.parse::<f64>().is_ok()
            || (n.contains([',', ' ', '_', '\u{a0}'])
                && n.replace([',', ' ', '_', '\u{a0}'], "")
                    .parse::<f64>()
                    .is_ok())
        {
            return Some(Kind::Number);
        }
    }
    if ["true", "false", "yes", "no"]
        .iter()
        .any(|v| s.eq_ignore_ascii_case(v))
    {
        return Some(Kind::Boolean);
    }
    Some(if DATE.is_match(s) {
        Kind::Date
    } else {
        Kind::Text
    })
}

/// 首行与最多五十条主体记录比较，九成非空值属于同类时才采纳列的类型证据。
fn header(rows: &[Row<'_>]) -> bool {
    if rows.len() < 2 {
        return false;
    }
    let head = &rows[0];
    let body = &rows[1..rows.len().min(51)];
    if mode(body.iter().map(Vec::len)).1 != head.len() {
        return false;
    }
    let mapper = CaseMapper::new();
    let mut seen = HashSet::new();
    let mut votes = 0;
    let mut data = 0;
    for (i, label) in head.iter().enumerate() {
        let folded = mapper.fold_string(label.trim());
        if folded.is_empty() {
            if i != 0 {
                return false;
            }
        } else if label.contains(['\n', '\r'])
            || label.chars().count() > 64
            || !seen.insert(folded.clone())
        {
            return false;
        }
        let mut counts = [0usize; 4];
        let mut repeated = false;
        let mut total = 0;
        for row in body {
            if let Some(cell) = row.get(i)
                && let Some(k) = kind(cell)
            {
                counts[k as usize] += 1;
                total += 1;
                repeated |= !folded.is_empty() && mapper.fold_string(cell.trim()) == folded;
            }
        }
        if total == 0 {
            continue;
        }
        if counts[..3].iter().any(|n| *n * 10 >= total * 9) {
            if kind(label) == Some(Kind::Text) || (i == 0 && folded.is_empty()) {
                votes += 1;
            } else {
                data += 1;
            }
        } else if repeated {
            data += 1;
        }
    }
    votes + data == 0 || votes > data
}

/// 每次扩容之前检测剩余预算，完全避免超出预算的转义后临时副本。
fn append(out: &mut String, s: &str, limit: usize) -> Result<()> {
    if s.len() > limit.saturating_sub(out.len()) {
        return Err(invalid(format!("CSV exceeds max_rendered_bytes={limit}")));
    }
    out.push_str(s);
    Ok(())
}

/// 直接复制普通文本片段，只替换特殊字符，合并 CRLF 为单个换行。
fn field(out: &mut String, s: &str, limit: usize) -> Result<()> {
    let mut start = 0;
    let mut it = s.char_indices().peekable();
    while let Some((i, c)) = it.next() {
        let mut next = i + c.len_utf8();
        let escaped = match c {
            '\r' => {
                if it.peek().is_some_and(|(_, c)| *c == '\n') {
                    next += 1;
                    it.next();
                }
                "<br>"
            }
            '\n' => "<br>",
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            '\'' => "&#x27;",
            c if forbidden(c) => "\u{fffd}",
            _ => continue,
        };
        append(out, &s[start..i], limit)?;
        append(out, escaped, limit)?;
        start = next;
    }
    append(out, &s[start..], limit)
}

/// 输出前按最大列数补空单元格，无需建立第二份矩形数据。
fn html(rows: &[Row<'_>], width: usize, has_header: bool, limit: usize) -> Result<String> {
    let mut out = String::new();
    append(&mut out, "<table>", limit)?;
    for (i, row) in rows.iter().enumerate() {
        let (open, close) = if has_header && i == 0 {
            ("\n    <th>", "</th>")
        } else {
            ("\n    <td>", "</td>")
        };
        append(&mut out, "\n  <tr>", limit)?;
        for j in 0..width {
            append(&mut out, open, limit)?;
            if let Some(s) = row.get(j) {
                field(&mut out, s, limit)?;
            }
            append(&mut out, close, limit)?;
        }
        append(&mut out, "\n  </tr>", limit)?;
    }
    append(&mut out, "\n</table>", limit)?;
    Ok(out)
}

#[derive(Default, Debug, Clone, Copy)]
pub struct CsvModel {
    pub limits: CsvLimits,
}
impl CsvModel {
    /// 将输入投影为单逻辑页，空文件也保留一页。
    pub fn predict(&self, bytes: &[u8], prefer_tab: bool) -> Result<RawPages> {
        if bytes.len() > self.limits.max_bytes {
            return Err(invalid(format!(
                "CSV exceeds max_bytes={}",
                self.limits.max_bytes
            )));
        }
        let text = decode(bytes)?;
        let (data, sep) = dialect(&text, prefer_tab);
        let (rows, width) = rows(data, sep, self.limits)?;
        if rows.is_empty() {
            return Ok(vec![Vec::new()]);
        }
        let table = html(&rows, width, header(&rows), self.limits.max_rendered_bytes)?;
        let mut item = docvortex_schema::RawBlock::new();
        item.insert("type".into(), json!("table"));
        item.insert("content".into(), table.into());
        Ok(vec![vec![item]])
    }
}
/// 默认预算下执行 CSV 或 TSV 表格分析。
pub fn convert_csv(bytes: &[u8], prefer_tab: bool) -> Result<RawPages> {
    CsvModel::default().predict(bytes, prefer_tab)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 验证五类预算的边界，在后续记录语法错误之前发现超限。
    #[test]
    fn budgets() {
        for (limits, error) in [
            (
                CsvLimits {
                    max_bytes: 3,
                    ..Default::default()
                },
                "max_bytes",
            ),
            (
                CsvLimits {
                    max_rows: 1,
                    ..Default::default()
                },
                "max_rows",
            ),
            (
                CsvLimits {
                    max_columns: 1,
                    ..Default::default()
                },
                "max_columns",
            ),
            (
                CsvLimits {
                    max_grid_slots: 3,
                    ..Default::default()
                },
                "max_grid_slots",
            ),
            (
                CsvLimits {
                    max_rendered_bytes: 60,
                    ..Default::default()
                },
                "max_rendered_bytes",
            ),
        ] {
            let err = CsvModel { limits }
                .predict(b"a,b\n1,2\n", false)
                .unwrap_err();
            assert!(err.message.contains(error));
        }
        let limits = CsvLimits {
            max_grid_slots: 3,
            ..Default::default()
        };
        assert_eq!(
            CsvModel { limits }
                .predict(b"a,b\n1,2\n\"unterminated", false)
                .unwrap_err()
                .message,
            "CSV exceeds max_grid_slots=3"
        );
        let wide = (",".repeat(16_383) + "\n").repeat(16);
        assert_eq!(
            convert_csv(wide.as_bytes(), false).unwrap_err().message,
            "CSV exceeds max_grid_slots=250000"
        );
    }

    /// 输出预算按实际 UTF-8 字节统计，控制字符和换行采用与基线相同的替换。
    #[test]
    fn exact_charge() {
        let rows = vec![vec![Cow::Borrowed("01"), Cow::Borrowed("&<>\"'\r\n\x01中")]];
        let want = "<table>\n  <tr>\n    <th>01</th>\n    <th>&amp;&lt;&gt;&quot;&#x27;<br>�中</th>\n  </tr>\n</table>";
        assert_eq!(html(&rows, 2, true, want.len()).unwrap(), want);
        assert!(html(&rows, 2, true, want.len() - 1).is_err());
        let mut output = String::new();
        assert!(field(&mut output, &"&".repeat(131072), 64).is_err());
        assert!(output.len() <= 64);
    }

    /// 检查表头投票、分隔符偏好、空页和物理行号。
    #[test]
    fn dialects() {
        assert_eq!(
            convert_csv(b"", false).unwrap(),
            vec![Vec::<docvortex_schema::RawBlock>::new()]
        );
        for (payload, tab, expected) in [
            ("a,b\tc\nd,e\tf\n", false, "<th>b\tc</th>"),
            ("a,b\tc\nd,e\tf\n", true, "<th>a,b</th>"),
            ("SeP=;\r\na,b;c\n1;2", true, "<th>a,b</th>"),
            ("1,10\n2,20\n3,30", false, "<td>1</td>"),
            ("value\none\n\ntwo\n", false, "<td></td>"),
            ("name,age\nAlice,30\nBob,40\n", false, "<th>name</th>"),
            (
                "a,b\n\"002\",\"\"\"test\"\"\"",
                false,
                "<td>&quot;test&quot;</td>",
            ),
        ] {
            let result = convert_csv(payload.as_bytes(), tab).unwrap();
            assert!(result[0][0]["content"].as_str().unwrap().contains(expected));
        }
        assert_eq!(
            convert_csv(b"a,b\r\n1,\"x\ny\r", false)
                .unwrap_err()
                .message,
            "Malformed CSV near physical line 3: unexpected end of data"
        );
    }

    /// 同时覆盖中西文编码、残缺 BOM 文档、UTF-16 代理对及双字节版本差异。
    #[test]
    fn encodings() {
        assert_eq!(
            decode(b"\xd0\xd5\xc3\xfb|\xc4\xea\xc1\xe4\n\xd5\xc5\xc8\xfd|30\n").unwrap(),
            "姓名|年龄\n张三|30\n"
        );
        assert_eq!(
            decode(b"name\tcity\nAndr\xe9\tZ\xfcrich\n").unwrap(),
            "name\tcity\nAndré\tZürich\n"
        );
        assert_eq!(decode(b"\xff\xfe\x3d\xd8\x00\xde").unwrap(), "😀");
        assert_eq!(
            decode_gb18030(b"\x81\x35\xf4\x37\xa8\xbc").unwrap(),
            "ḿ\u{e7c7}"
        );
        assert!(decode_gb18030(b"\x80").is_none());
        assert!(decode(b"a,b\n1,\x81\n").is_err());
        assert!(
            decode(b"\xff\xfe\x00")
                .unwrap_err()
                .message
                .contains("truncated data")
        );
        assert!(
            decode(b"\xef\xbb\xbf\x80")
                .unwrap_err()
                .message
                .contains("invalid start byte")
        );
    }
}
