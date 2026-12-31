//! 公共内容、渲染片段、表格状态绑定，复用 SDK 的协议类型。
use crate::sdk::{decode, err};
use docvortex::{
    content::{self, inline, spans, table, text},
    render::{fragments, markdown},
    schema::{self, BBox, InlineSpan},
};
use pyo3::{exceptions::PyValueError, prelude::*};
use serde_json::{json, Value};

/// 原文档中 PDF 文本按模型块逐个更新。
#[pyfunction]
fn normalize_pdf(data: &str) -> PyResult<String> {
    let mut pages: Vec<Vec<schema::RawBlock>> = decode(data)?;
    content::normalize_pdf_model_text(&mut pages);
    Ok(json!(pages).to_string())
}

/// 使用已验证的语义 Span 调用公开的结构化行内操作。
#[pyfunction]
#[pyo3(signature=(op,data,argument,start,end,callback))]
fn inline_content(
    py: Python<'_>,
    op: &str,
    data: &str,
    argument: &str,
    start: isize,
    end: Option<isize>,
    callback: Option<Py<PyAny>>,
) -> PyResult<String> {
    if op == "join" {
        let groups: Vec<Vec<InlineSpan>> = decode(data)?;
        return Ok(json!(inline::join_inline_spans(groups)).to_string());
    }
    let input: Vec<InlineSpan> = decode(data)?;
    let out = match op {
        "plain" => return Ok(schema::inline_text(&input)),
        "normalize" => schema::normalize_inline_spans(input),
        "strip" => inline::strip_inline_spans(&input),
        "replace" => inline::replace_inline_text(&input, argument),
        "slice" => inline::slice_inline_spans(&input, start, end),
        "map" => {
            let cb = callback.ok_or_else(|| PyValueError::new_err("Missing transform"))?;
            let mut failure = None;
            let out = inline::map_text_span_content(&input, |s| {
                if failure.is_some() {
                    return String::new();
                }
                match cb.bind(py).call1((s,)).and_then(|o| o.extract()) {
                    Ok(s) => s,
                    Err(e) => {
                        failure = Some(e);
                        String::new()
                    }
                }
            });
            if let Some(e) = failure {
                return Err(e);
            }
            out
        }
        "index" => fragments::strip_index_page_tail(&input),
        "list" => return Ok(json!(fragments::parse_list_item_marker(&input)).to_string()),
        "render" => return Ok(markdown::render_inline_content(&input, &decode(argument)?)),
        _ => return Err(PyValueError::new_err("Unknown inline operation")),
    };
    Ok(json!(out).to_string())
}

/// 原始字典保留任意扩展字段，只有需要语义校验的操作才把它们提升为类型对象。
#[pyfunction]
#[pyo3(signature=(op,raw,s,extra,start,end))]
fn raw_spans(
    op: &str,
    raw: &str,
    s: &str,
    extra: &str,
    start: isize,
    end: Option<isize>,
) -> PyResult<String> {
    let mut out: Vec<Value> = decode(raw)?;
    match op {
        "append_text_span" => spans::append_text_span(&mut out, s, &decode::<Vec<_>>(extra)?),
        "append_code_span" => spans::append_code_span(&mut out, s),
        "append_equation_span" => spans::append_equation_span(&mut out, s),
        "append_hyperlink_span" => {
            let url: Option<String> = decode(s)?;
            spans::append_hyperlink_span(&mut out, decode(extra)?, url.as_deref())
        }
        "extend_inline_spans" => spans::extend_inline_spans(&mut out, decode::<Vec<Value>>(extra)?),
        "inline_span_plain_text" => return Ok(spans::inline_span_plain_text(&out)),
        "normalize_span_dicts" => out = spans::normalize_span_dicts(&out).map_err(err)?,
        "slice_span_dicts" => out = spans::slice_span_dicts(&out, start, end).map_err(err)?,
        "strip_span_dicts" => out = spans::strip_span_dicts(&out).map_err(err)?,
        _ => return Err(PyValueError::new_err("Unknown span operation")),
    }
    Ok(json!(out).to_string())
}

#[pyclass(frozen, module = "docvortex._native")]
struct Table {
    state: table::TableMergeState,
}
#[pymethods]
impl Table {
    /// 只在请求状态时构造宿主可见的行和布局指标。
    fn view(&self) -> PyResult<String> {
        let t = &self.state;
        let mut tail = table::Occupied::new();
        let mut remaining = 1_000_000usize;
        for (length, start, end) in t.tail_ranges().filter(|(_, start, end)| end > start) {
            remaining = remaining
                .checked_sub(length.saturating_mul(end - start))
                .ok_or_else(|| {
                    pyo3::exceptions::PyValueError::new_err(
                        "Table span exceeds materialization budget",
                    )
                })?;
            for row in 0..length {
                tail.entry(row).or_default().extend(start..end);
            }
        }
        Ok(json!({"front":t.front_cache(),"tail":tail,"total_cols":t.total_cols,"row_effective_cols":t.row_effective_cols,
                   "last_data_row_metrics":t.last_data_row_metrics}).to_string())
    }
    /// 返回跨行占位后的单元格区间。
    fn segments(&self, index: isize, initial: Option<table::Occupied>) -> String {
        json!(table::build_row_rendered_cell_segments(
            &self.state,
            index,
            initial.as_ref()
        ))
        .to_string()
    }
    /// 按视觉段计数。
    fn count(&self, index: isize) -> usize {
        table::calculate_row_rendered_segments(&self.state, index)
    }
    /// 在两张表之间比较表头。
    fn headers(&self, other: &Self, limit: usize) -> (usize, bool, Vec<Vec<String>>) {
        table::detect_table_headers(&self.state, &other.state, limit)
    }
    /// 跨行单元格延长表头占用范围。
    fn expand(&self, count: isize) -> isize {
        table::expand_header_count_by_rowspan(&self.state, count)
    }
    /// 依据结构和可选边界框判断能否续接。
    fn mergeable(&self, other: &Self, current: Option<BBox>, previous: Option<BBox>) -> bool {
        table::can_merge_by_structure(&self.state, &other.state, current, previous)
    }
}
/// 保存可跨调用复用的解析状态，避免重复解析行。
#[pyfunction]
fn table_state(html: &str, limit: usize) -> Option<Table> {
    table::build_table_state_from_html(html, limit).map(|state| Table { state })
}
/// 直接返回 SDK 处理后的原始块对象。
#[pyfunction]
fn merge_tables(raw: &str, current: Option<&str>) -> PyResult<String> {
    if let Some(current) = current {
        Ok(json!(table::merge_table_content(&decode(raw)?, &decode(current)?)).to_string())
    } else {
        let mut pages: Vec<Value> = decode(raw)?;
        table::merge_table(&mut pages);
        Ok(json!(pages).to_string())
    }
}

/// 函数签名仅做宿主类型转换，字符串规则由共享 SDK 维护。
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    macro_rules! expose{
        ($name:ident($($k:ident:$ty:ty),*) -> $out:ty, $body:expr) => {{
            /// 转发公开的文本或渲染片段操作。
            #[pyfunction]
            fn $name($($k:$ty),*) -> $out { $body }
            m.add_function(wrap_pyfunction!($name,m)?)?;
        }};
    }
    expose!(
        is_hyphen_at_line_end(s: &str) -> bool,
        text::is_hyphen_at_line_end(s)
    );
    expose!(full_to_half(s: &str) -> String, text::full_to_half(s));
    expose!(
        full_to_half_exclude_marks(s: &str) -> String,
        text::full_to_half_exclude_marks(s)
    );
    expose!(
        clean_isolated_formula(s: &str) -> String,
        text::clean_isolated_formula(s).into()
    );
    expose!(
        normalize_formula_content_for_tag(s: &str) -> String,
        text::normalize_formula_content_for_tag(s).into()
    );
    expose!(
        normalize_formula_tag_content(s: &str) -> String,
        text::normalize_formula_tag_content(s)
    );
    expose!(
        resolve_text_line_boundary(a: &str, b: &str) -> (String, String),
        {
            let (a, b) = text::resolve_text_line_boundary(a, b);
            (a.into(), b.into())
        }
    );
    expose!(
        build_tagged_formula_content(a: &str, b: &str) -> Option<String>,
        text::build_tagged_formula_content(a, b)
    );
    expose!(
        merge_text_line_contents(lines: Vec<String>) -> String,
        text::merge_text_line_contents(lines)
    );
    expose!(
        render_internal_link(a: &str, b: &str) -> String,
        markdown::render_internal_link(a, b)
    );
    expose!(
        normalize_image_source(s: &str) -> String,
        markdown::normalize_image_source(s)
    );
    expose!(
        resolve_image_source(s: &str, base: &str) -> PyResult<Option<String>>,
        Ok(markdown::resolve_image_source(&decode(s)?, base))
    );
    expose!(
        format_embedded_html(s: &str, base: &str, d: &str) -> PyResult<String>,
        Ok(markdown::format_embedded_html(s, base, &decode(d)?))
    );
    m.add_function(wrap_pyfunction!(inline_content, m)?)?;
    m.add_function(wrap_pyfunction!(raw_spans, m)?)?;
    m.add_function(wrap_pyfunction!(normalize_pdf, m)?)?;
    m.add_function(wrap_pyfunction!(table_state, m)?)?;
    m.add_function(wrap_pyfunction!(merge_tables, m)?)?;
    Ok(())
}
