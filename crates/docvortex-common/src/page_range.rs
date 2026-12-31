//! 未绑定的输入、选页后的源页号、历史结果三种页码语义分离。
use docvortex_schema::{DocumentError, Result};
use num_bigint::{BigInt, Sign};
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};

pub const PAGE_RANGE_DESCRIPTION: &str = concat!(
    "PDF page selection: 1-based inclusive ranges, e.g. '1-5,8,r3-r1'; ",
    "'r1' is the last page and 'all' selects every page. Blank means unspecified. ",
    "Selections are sorted and deduplicated; out-of-bounds pages are omitted. ",
    "Reversed ranges, '~' and negative page numbers are invalid."
);
type Interval = (BigInt, BigInt);

/// 旧入口保留零基末页，负数或未给出代表最后一页。
pub fn get_end_page_id(end: Option<i64>, page_count: usize) -> i64 {
    let last = i64::try_from(page_count).unwrap_or(i64::MAX) - 1;
    end.filter(|n| *n >= 0).unwrap_or(last).min(last)
}

use crate::unicode::repr;

/// 各公开入口统一报告错误码、原始范围和错误原因。
fn invalid(raw: &str, reason: &str) -> DocumentError {
    DocumentError::request(
        "page_range_invalid",
        format!("Invalid page range {}: {reason}", repr(raw)),
        Some("page_range"),
    )
}

/// 使用负数暂存倒数页，保留超过机器字长的端点以便后续正确裁剪。
fn endpoint(raw: &str, s: &str) -> Result<BigInt> {
    let digits = s.strip_prefix('r').unwrap_or(s);
    if digits.len() > 4300 {
        return Err(invalid(raw, "page number is too large"));
    }
    let n = BigInt::parse_bytes(digits.as_bytes(), 10)
        .ok_or_else(|| invalid(raw, "page number is too large"))?;
    Ok(if s.starts_with('r') { -n } else { n })
}

/// 先做不依赖文档页数的语法及同方向逆序检查。
fn segments(raw: &str) -> Result<Option<Vec<Interval>>> {
    static SEGMENT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(r?[1-9][0-9]*)(?:\s*-\s*(r?[1-9][0-9]*))?$").unwrap());
    if matches!(raw.trim(), "" | "all") {
        return Ok(None);
    }
    let mut parts = Vec::new();
    for part in raw.trim().split(',') {
        let cap = SEGMENT
            .captures(part.trim())
            .ok_or_else(|| invalid(raw, "expected a page, an inclusive range, or 'all'"))?;
        let start = endpoint(raw, &cap[1])?;
        let end = match cap.get(2) {
            Some(m) => endpoint(raw, m.as_str())?,
            None => start.clone(),
        };
        if start.sign() == end.sign() && start > end {
            return Err(invalid(raw, "reversed ranges are not supported"));
        }
        parts.push((start, end));
    }
    Ok(Some(parts))
}

/// 排序后合并相邻或重叠的闭区间，统计数量无需逐页分配。
fn merge(mut intervals: Vec<Interval>) -> Vec<Interval> {
    intervals.sort_unstable();
    let mut out: Vec<Interval> = Vec::new();
    for (a, b) in intervals {
        if let Some(last) = out.last_mut()
            && a <= &last.1 + 1u8
        {
            if b > last.1 {
                last.1 = b;
            }
        } else {
            out.push((a, b));
        }
    }
    out
}

/// 把尚未绑定页数的负端点恢复为 rN。
fn format_end(n: &BigInt) -> String {
    if n.sign() == Sign::Plus {
        n.to_string()
    } else {
        format!("r{}", -n)
    }
}
/// 输出无多余空白的闭区间并缩写单页。
fn format_intervals(intervals: &[Interval]) -> String {
    intervals
        .iter()
        .map(|(a, b)| {
            if a == b {
                format_end(a)
            } else {
                format!("{}-{}", format_end(a), format_end(b))
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// 前置校验请求，尚不能求值的倒数页保持输入顺序。
pub fn normalize_page_range_input(raw: &str) -> Result<String> {
    let Some(mut parts) = segments(raw)? else {
        return Ok(raw.trim().to_owned());
    };
    if parts
        .iter()
        .all(|(a, b)| a.sign() == Sign::Plus && b.sign() == Sign::Plus)
    {
        parts = merge(parts);
    }
    Ok(format_intervals(&parts))
}

/// 绑定文档总页数后先排除逆序，再取有效范围与所选区间的交集。
fn resolved(raw: &str, count: usize) -> Result<Vec<Interval>> {
    let parts = segments(raw)?;
    if count == 0 {
        return Err(invalid(raw, "document has no available pages"));
    }
    let last = BigInt::from(count);
    let Some(parts) = parts else {
        return Ok(vec![(1.into(), last)]);
    };
    let convert = |n: BigInt| {
        if n.sign() == Sign::Minus {
            &last + n + 1u8
        } else {
            n
        }
    };
    let mut intervals = vec![];
    for (a, b) in parts {
        let (a, b) = (convert(a), convert(b));
        if a > b {
            return Err(invalid(raw, "reversed ranges are not supported"));
        }
        let (a, b) = (a.max(1.into()), b.min(last.clone()));
        if a <= b {
            intervals.push((a, b));
        }
    }
    if intervals.is_empty() {
        return Err(invalid(
            raw,
            "selection does not contain any available pages",
        ));
    }
    Ok(merge(intervals))
}

/// 把可用页转为去重、升序的零基原始页索引。
pub fn parse_page_range(raw: &str, page_count: usize) -> Result<Vec<usize>> {
    let mut result = Vec::new();
    for (a, b) in resolved(raw, page_count)? {
        let start: usize = a.try_into().expect("within page count");
        let end: usize = b.try_into().expect("within page count");
        result
            .try_reserve(end - start + 1)
            .map_err(|_| invalid(raw, "page number is too large"))?;
        result.extend(start - 1..end);
    }
    Ok(result)
}

/// 解析倒数页并返回确定的一基闭区间文本。
pub fn expand_page_range(raw: &str, page_count: usize) -> Result<String> {
    Ok(format_intervals(&resolved(raw, page_count)?))
}

/// 仅在历史结果读取时兼容半角波浪线，禁止依赖原件页数的端点。
fn absolute(raw: &str) -> Result<Vec<Interval>> {
    if raw.trim().is_empty() {
        return Ok(vec![]);
    }
    match segments(&raw.replace('~', "-"))? {
        Some(parts)
            if parts
                .iter()
                .all(|(a, b)| a.sign() == Sign::Plus && b.sign() == Sign::Plus) =>
        {
            Ok(merge(parts))
        }
        _ => Err(invalid(raw, "page count is required to resolve all/rN")),
    }
}
/// 规范化已有结果的范围，不回写来源。
pub fn normalize_result_page_range(raw: &str) -> Result<String> {
    Ok(format_intervals(&absolute(raw)?))
}

/// 读取已求值结果为一基页码集合。
pub fn parse_page_range_set(raw: &str) -> Result<HashSet<usize>> {
    let mut pages = HashSet::new();
    for (a, b) in absolute(raw)? {
        let number =
            |n: BigInt| usize::try_from(n).map_err(|_| invalid(raw, "page number is too large"));
        let (start, end) = (number(a)?, number(b)?);
        pages
            .try_reserve(end - start + 1)
            .map_err(|_| invalid(raw, "page number is too large"))?;
        pages.extend(start..=end);
    }
    Ok(pages)
}

/// 直接累加闭区间长度，保持与选页总量无关的内存占用。
pub fn count_pages_in_range(raw: &str) -> Result<usize> {
    let n: BigInt = absolute(raw)?.into_iter().map(|(a, b)| b - a + 1u8).sum();
    n.try_into()
        .map_err(|_| invalid(raw, "page number is too large"))
}

/// 把一基页码集合压缩成去重排序后的闭区间。
pub fn format_page_range(numbers: impl IntoIterator<Item = usize>) -> String {
    format_intervals(&merge(
        numbers.into_iter().map(|v| (v.into(), v.into())).collect(),
    ))
}
