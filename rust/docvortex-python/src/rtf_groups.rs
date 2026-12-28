//! RTF 组范围的批量绑定：借用不可变 bytes，释放 GIL 后只运行纯字节扫描。

use docvortex_core::rtf_groups::{Scanner, Token};
use pyo3::{prelude::*, types::PyBytes};
use std::sync::atomic::{AtomicUsize, Ordering};

type ScanRecord = (Vec<(usize, usize)>, Option<(bool, String)>);

static CALLS: AtomicUsize = AtomicUsize::new(0);
static BYTES: AtomicUsize = AtomicUsize::new(0);
static GROUPS: AtomicUsize = AtomicUsize::new(0);
static FAILURES: AtomicUsize = AtomicUsize::new(0);

/// 一次扫描返回组偏移或带分类的错误，由 Python 保留既有异常类型。
#[pyfunction]
pub(super) fn rtf_group_spans(
    py: Python<'_>,
    data: &Bound<'_, PyBytes>,
    direct_only: bool,
    max_tokens: usize,
    max_depth: usize,
) -> ScanRecord {
    let input = data.as_bytes();
    let result = py.detach(|| {
        docvortex_core::rtf_groups::group_spans(input, direct_only, max_tokens, max_depth)
    });
    CALLS.fetch_add(1, Ordering::Relaxed);
    BYTES.fetch_add(input.len(), Ordering::Relaxed);
    match result {
        Ok(groups) => {
            GROUPS.fetch_add(groups.len(), Ordering::Relaxed);
            (groups, None)
        }
        Err(error) => {
            FAILURES.fetch_add(1, Ordering::Relaxed);
            (Vec::new(), Some((error.resource_limit, error.message)))
        }
    }
}

/// 返回已完成扫描的调用、输入字节、组数和失败次数，供真实入口核验。
#[pyfunction]
pub(super) fn rtf_group_stats() -> (usize, usize, usize, usize) {
    (
        CALLS.load(Ordering::Relaxed),
        BYTES.load(Ordering::Relaxed),
        GROUPS.load(Ordering::Relaxed),
        FAILURES.load(Ordering::Relaxed),
    )
}

type TokenRecord = (&'static str, usize, usize, usize, Option<i32>);

/// 按固定上限返回词法位置；先前成功的词仍可消费，错误在同一源位置交给 Python 抛出。
#[pyfunction]
pub(super) fn rtf_token_batch(
    py: Python<'_>,
    data: &Bound<'_, PyBytes>,
    cursor: usize,
    depth: usize,
    count: usize,
    max_tokens: usize,
    max_depth: usize,
) -> (Vec<TokenRecord>, usize, Option<(bool, String)>) {
    let data = data.as_bytes();
    py.detach(|| {
        let mut scanner = Scanner {
            cursor,
            depth,
            count,
        };
        let mut rows = Vec::new();
        for _ in 0..256 {
            let start = scanner.cursor;
            let token = match scanner.next(data, max_tokens, max_depth) {
                Ok(Some(token)) => token,
                Ok(None) => break,
                Err(error) => {
                    return (
                        rows,
                        scanner.depth,
                        Some((error.resource_limit, error.message)),
                    )
                }
            };
            let (kind, offset, number) = match token {
                Token::Open => ("open", 0, None),
                Token::Close => ("close", 0, None),
                Token::Text => ("text", start, None),
                Token::Symbol(value) => ("symbol", 0, Some(value.into())),
                Token::Hex(value) => ("hex", 0, Some(value)),
                Token::Word(end, param) => ("word", end, param),
                Token::Binary(payload) => ("binary", payload, None),
            };
            rows.push((kind, start, scanner.cursor, offset, number));
        }
        (rows, scanner.depth, None)
    })
}
