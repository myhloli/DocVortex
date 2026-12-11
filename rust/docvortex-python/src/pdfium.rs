//! 仅在现有 Python guard 内借用同一 PDFium 的函数和 textpage，不拥有或关闭任何句柄。

use pyo3::exceptions::{PyException, PyMemoryError, PyValueError};
use pyo3::prelude::*;
pyo3::create_exception!(_native, PdfiumReadError, PyException);

use docvortex_core::extraction;
use docvortex_pdfium::{Fonts, ReadError, Record};

pub const RECORD_BATCH_SIZE: usize = 1024;

/// 在已核验 ABI 和页面锁内批量复制标记栈，不保留任何借用句柄。
#[pyfunction]
pub fn read_pdfium_marked_content(
    addresses: Vec<usize>,
    objects: Vec<usize>,
) -> PyResult<docvortex_pdfium::marked_content::MarkedContent> {
    unsafe { docvortex_pdfium::marked_content::read(addresses, objects) }.map_err(|error| {
        match error {
            ReadError::InvalidInput(message) => PyValueError::new_err(message),
            ReadError::Pdfium(message) => PdfiumReadError::new_err(message),
            ReadError::Allocation(message) => PyMemoryError::new_err(message),
        }
    })
}

/// 在现有锁和文本页生命周期内批量读取字符 Form 编号，结果不含借用地址。
#[pyfunction]
pub fn read_pdfium_char_form_owners(
    function: usize,
    handle: usize,
    count: usize,
    owners: std::collections::HashMap<usize, usize>,
) -> PyResult<Vec<Option<usize>>> {
    unsafe { docvortex_pdfium::read_char_form_owners(function, handle, count, owners) }.map_err(
        |error| match error {
            ReadError::InvalidInput(message) => PyValueError::new_err(message),
            ReadError::Pdfium(message) => PdfiumReadError::new_err(message),
            ReadError::Allocation(message) => PyMemoryError::new_err(message),
        },
    )
}

/// 仅在最终边界构造点和端点索引，Python 复用同一点对象建立直线记录。
#[pyfunction]
pub fn read_pdfium_subpaths(
    addresses: Vec<usize>,
    handle: usize,
) -> PyResult<Vec<(Vec<(f64, f64)>, Vec<(usize, usize)>, bool)>> {
    // Python 适配器验证 ABI 并持有运行库、页面和锁，本次读取不释放 GIL。
    let records =
        unsafe { docvortex_pdfium::paths::read_subpaths(addresses, handle) }.map_err(|error| {
            match error {
                ReadError::InvalidInput(message) => PyValueError::new_err(message),
                ReadError::Pdfium(message) => PdfiumReadError::new_err(message),
                ReadError::Allocation(message) => PyMemoryError::new_err(message),
            }
        })?;
    Ok(records
        .into_iter()
        .map(|item| (item.points, item.lines, item.closed))
        .collect())
}

type ObjectRecord = (
    usize,
    (f64, f64, f64, f64, f64, f64),
    (f64, f64, f64, f64, f64, f64),
    usize,
    Option<(f64, f64, f64, f64)>,
);

/// 对象记录按固定批次物化，防止整页 Python 元组与最终路径证据同时驻留。
#[pyclass(module = "docvortex._native")]
pub struct PdfiumObjectBatches {
    records: std::vec::IntoIter<docvortex_pdfium::objects::Object>,
}

#[pymethods]
impl PdfiumObjectBatches {
    /// 迭代纯数值；借用地址仍须由调用方在页面作用域内消费。
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// 每批最多生成 1024 条对象记录，不持有或释放 PDFium 资源。
    fn __next__(&mut self) -> Option<Vec<ObjectRecord>> {
        let records: Vec<_> = self
            .records
            .by_ref()
            .take(RECORD_BATCH_SIZE)
            .map(|(handle, matrix, parent, depth, clip)| {
                (
                    handle,
                    matrix.into(),
                    parent.into(),
                    depth,
                    clip.map(Into::into),
                )
            })
            .collect();
        if records.is_empty() {
            None
        } else {
            Some(records)
        }
    }
}

/// 同步消费对象遍历；返回地址只能由持有页面的适配器立即使用。
#[pyfunction(signature = (addresses, handle, kind, max_depth, root=None))]
pub fn read_pdfium_objects(
    addresses: Vec<usize>,
    handle: usize,
    kind: i32,
    max_depth: usize,
    root: Option<(bool, [f64; 6], usize, Option<[f64; 4]>)>,
) -> PyResult<PdfiumObjectBatches> {
    // ABI、运行库和页面由适配器保持存活，全程保留 GIL 与既有运行时锁。
    let records = unsafe {
        if let Some(root) = root {
            docvortex_pdfium::objects::read_objects_from(addresses, handle, kind, max_depth, root)
        } else {
            docvortex_pdfium::objects::read_objects(addresses, handle, kind, max_depth)
        }
    }
    .map_err(|error| match error {
        ReadError::InvalidInput(message) => PyValueError::new_err(message),
        ReadError::Pdfium(message) => PdfiumReadError::new_err(message),
        ReadError::Allocation(message) => PyMemoryError::new_err(message),
    })?;
    Ok(PdfiumObjectBatches {
        records: records.into_iter(),
    })
}

type TextVisibilityRecord = (usize, bool, Option<(f64, f64, f64, f64)>);
type RootPaintRecord = (usize, ObjectRecord);
type TextPaintRecord = (usize, usize, (f64, f64, f64, f64));
type PaintVisibilityRecord = (
    Vec<TextVisibilityRecord>,
    Vec<RootPaintRecord>,
    Vec<TextPaintRecord>,
);

/// 沿用标准 ABI 与页面锁，返回的顶层 Path 地址由适配器在本页内立即核验。
#[pyfunction]
pub fn read_pdfium_text_visibility_with_roots(
    addresses: Vec<usize>,
    handle: usize,
    frame: [f64; 4],
    rotation: i32,
    max_depth: usize,
) -> PyResult<PaintVisibilityRecord> {
    let (texts, paths, bounds) = unsafe {
        docvortex_pdfium::objects::read_text_visibility_with_roots(
            addresses, handle, frame, rotation, max_depth,
        )
    }
    .map_err(|error| match error {
        ReadError::InvalidInput(message) => PyValueError::new_err(message),
        ReadError::Pdfium(message) => PdfiumReadError::new_err(message),
        ReadError::Allocation(message) => PyMemoryError::new_err(message),
    })?;
    Ok((
        texts
            .into_iter()
            .map(|(a, b, c)| (a, b, c.map(Into::into)))
            .collect(),
        paths
            .into_iter()
            .map(|(order, (a, b, c, d, e))| (order, (a, b.into(), c.into(), d, e.map(Into::into))))
            .collect(),
        bounds
            .into_iter()
            .map(|(order, address, bbox)| (order, address, bbox.into()))
            .collect(),
    ))
}

/// 单次 TEXT 遍历返回绘制状态与页面视觉裁剪，供 Python 建立地址索引。
#[pyfunction]
pub fn read_pdfium_text_visibility(
    addresses: Vec<usize>,
    handle: usize,
    frame: [f64; 4],
    rotation: i32,
    max_depth: usize,
) -> PyResult<Vec<TextVisibilityRecord>> {
    let records = unsafe {
        docvortex_pdfium::objects::read_text_visibility(
            addresses, handle, frame, rotation, max_depth,
        )
    }
    .map_err(|error| match error {
        ReadError::InvalidInput(message) => PyValueError::new_err(message),
        ReadError::Pdfium(message) => PdfiumReadError::new_err(message),
        ReadError::Allocation(message) => PyMemoryError::new_err(message),
    })?;
    Ok(records
        .into_iter()
        .map(|(address, visible, clip)| (address, visible, clip.map(Into::into)))
        .collect())
}

/// 按固定批次向 Python 物化轴线数值记录，避免整页同时持有两份大列表。
#[pyclass(module = "docvortex._native")]
pub struct PdfiumDrawingLineBatches {
    records: std::vec::IntoIter<docvortex_pdfium::drawing_lines::Line>,
}

#[pymethods]
impl PdfiumDrawingLineBatches {
    /// 返回当前迭代器以供页面作用域内同步消费。
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// 每次最多返回 1024 条线，剩余记录仍留在 Rust 内。
    fn __next__(&mut self) -> Option<Vec<docvortex_pdfium::drawing_lines::Line>> {
        let records: Vec<_> = self.records.by_ref().take(RECORD_BATCH_SIZE).collect();
        if records.is_empty() {
            None
        } else {
            Some(records)
        }
    }
}

/// 对简单描边 Path 批量提取轴线；不支持的复杂页返回 None 供参考实现处理。
#[pyfunction]
pub fn read_pdfium_drawing_lines(
    addresses: Vec<usize>,
    handle: usize,
    bbox: [f64; 4],
    rotation: i32,
) -> PyResult<Option<PdfiumDrawingLineBatches>> {
    let records = unsafe {
        docvortex_pdfium::drawing_lines::read_fast_lines(addresses, handle, bbox, rotation)
    }
    .map_err(|error| match error {
        ReadError::InvalidInput(message) => PyValueError::new_err(message),
        ReadError::Pdfium(message) => PdfiumReadError::new_err(message),
        ReadError::Allocation(message) => PyMemoryError::new_err(message),
    })?;
    Ok(records.map(|items| PdfiumDrawingLineBatches {
        records: items.into_iter(),
    }))
}

/// 暴露最近一次显式剖析的绘图线读取阶段耗时，单位为纳秒。
#[pyfunction]
pub fn pdfium_drawing_line_stage_stats() -> (u64, u64, u64) {
    docvortex_pdfium::drawing_lines::stage_stats()
}

type PathLineRecord = docvortex_pdfium::path_evidence::Line;
type PathInfoRecord = docvortex_pdfium::path_evidence::PathInfo;

/// 按固定批次物化 Path 绘图线，页面证据仍留在 Rust 直到 Python 消费。
#[pyclass(module = "docvortex._native")]
pub struct PdfiumPathLineBatches {
    records: std::vec::IntoIter<PathLineRecord>,
}

#[pymethods]
impl PdfiumPathLineBatches {
    /// 返回当前批次迭代器。
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// 每次最多返回 1024 条未合并轴线。
    fn __next__(&mut self) -> Option<Vec<PathLineRecord>> {
        let records: Vec<_> = self.records.by_ref().take(RECORD_BATCH_SIZE).collect();
        (!records.is_empty()).then_some(records)
    }
}

/// 按固定批次物化 Path 摘要，避免整页记录在边界外重复保存。
#[pyclass(module = "docvortex._native")]
pub struct PdfiumPathInfoBatches {
    records: std::vec::IntoIter<PathInfoRecord>,
}

#[pymethods]
impl PdfiumPathInfoBatches {
    /// 返回当前批次迭代器。
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// 每次最多返回 1024 条路径摘要。
    fn __next__(&mut self) -> Option<Vec<PathInfoRecord>> {
        let records: Vec<_> = self.records.by_ref().take(RECORD_BATCH_SIZE).collect();
        (!records.is_empty()).then_some(records)
    }
}

/// 单次遍历批量生成 Path 双侧证据；复杂状态也留在原生路径中复刻。
#[pyfunction]
pub fn read_pdfium_path_evidence(
    py: Python<'_>,
    addresses: Vec<usize>,
    handle: usize,
    frame: [f64; 4],
    rotation: i32,
    max_depth: usize,
    want_lines: bool,
    want_infos: bool,
) -> PyResult<Option<(PdfiumPathLineBatches, PdfiumPathInfoBatches)>> {
    if !want_lines && !want_infos {
        return Err(PyValueError::new_err(
            "PDFium path evidence requires one output side",
        ));
    }
    let hypot = py.import("math")?.getattr("hypot")?;
    let round = py.import("builtins")?.getattr("round")?;
    let records = unsafe {
        docvortex_pdfium::path_evidence::read_path_evidence_with_hypot(
            addresses,
            handle,
            frame,
            rotation,
            max_depth,
            want_lines,
            want_infos,
            // 保持解释器 math.hypot 的逐位语义；异常输入由其返回 NaN/Inf，不中断同页。
            |x: f64, y: f64| {
                hypot
                    .call1((x, y))
                    .and_then(|value| value.extract::<f64>())
                    .unwrap_or(f64::NAN)
            },
            // 仅开放四角 Path 进入此回调，保留 Python round(value, 3) 的临界值语义。
            |value: f64| {
                round
                    .call1((value, 3))
                    .and_then(|result| result.extract::<f64>())
                    .unwrap_or(f64::NAN)
            },
        )
    }
    .map_err(|error| match error {
        ReadError::InvalidInput(message) => PyValueError::new_err(message),
        ReadError::Pdfium(message) => PdfiumReadError::new_err(message),
        ReadError::Allocation(message) => PyMemoryError::new_err(message),
    })?;
    let (lines, infos) = records;
    Ok(Some((
        PdfiumPathLineBatches {
            records: lines.into_iter(),
        },
        PdfiumPathInfoBatches {
            records: infos.into_iter(),
        },
    )))
}

type VisualRecord = (
    u32,
    f64,
    usize,
    f64,
    i32,
    usize,
    Option<i32>,
    [f64; 4],
    Option<(f64, f64, f64, f64)>,
    Option<(f64, f64, f64, f64)>,
    Option<(f64, f64)>,
    Option<bool>,
);

/// 原始字符保留在 Rust，每批直接生成最终坐标，省去 Python 几何重打包。
#[pyclass(module = "docvortex._native")]
pub struct PdfiumVisualCharacterBatches {
    records: std::vec::IntoIter<Record>,
    frame: [f64; 4],
    rounded: [f64; 2],
    angle: i32,
    extended: bool,
}

#[pymethods]
impl PdfiumVisualCharacterBatches {
    /// 数值记录不依赖已关闭的 PDFium 页面，允许延后消费。
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// 在固定批次内融合坐标转换，原始几何不会先物化为 Python 元组。
    fn __next__(&mut self, py: Python<'_>) -> Option<Vec<VisualRecord>> {
        let chunk: Vec<_> = self.records.by_ref().take(RECORD_BATCH_SIZE).collect();
        if chunk.is_empty() {
            return None;
        }
        let (frame, rounded, angle, extended) =
            (self.frame, self.rounded, self.angle, self.extended);
        Some(py.detach(move || {
            let rows = chunk
                .iter()
                .map(|record| {
                    let selected = if record.1 == 0.0 { record.2 } else { record.3 };
                    // 读取阶段已验证每个字符的选定框，缺失框在 FFI 返回前报错。
                    (
                        selected.expect("validated character box").into(),
                        if extended {
                            record.2.map(Into::into)
                        } else {
                            None
                        },
                        if extended {
                            record.3.map(Into::into)
                        } else {
                            None
                        },
                        record.9.map(Into::into),
                    )
                })
                .collect();
            let visual = extraction::materialize(rows, frame, rounded, angle);
            chunk
                .into_iter()
                .zip(visual)
                .map(|(record, (layout, loose, tight, origin))| {
                    (
                        record.0,
                        record.1,
                        record.4,
                        record.5,
                        record.6,
                        record.7,
                        record.8,
                        layout,
                        loose.map(Into::into),
                        tight.map(Into::into),
                        origin.map(Into::into),
                        record.10,
                    )
                })
                .collect()
        }))
    }
}

/// 借用当前运行库同步读取；之后的坐标转换只依赖自有 Rust 数据。
#[pyfunction]
#[pyo3(signature=(addresses, handle, count, extended, frame, angle, unicode_fallback=None))]
pub fn read_pdfium_visual_batches(
    py: Python<'_>,
    addresses: Vec<usize>,
    handle: usize,
    count: usize,
    extended: bool,
    frame: [f64; 4],
    angle: i32,
    unicode_fallback: Option<&Bound<'_, PyAny>>,
) -> PyResult<(PdfiumVisualCharacterBatches, Fonts)> {
    if !frame.iter().all(|value| value.is_finite()) || ![0, 90, 180, 270].contains(&angle) {
        return Err(PyValueError::new_err("invalid PDFium visual frame"));
    }
    let (mut records, fonts) = read_pdfium_data(addresses, handle, count, extended)?;
    apply_unicode_fallback(py, &mut records, &fonts, unicode_fallback)?;
    Ok((
        PdfiumVisualCharacterBatches {
            records: records.into_iter(),
            frame,
            rounded: [
                (frame[2] - frame[0]).abs().ceil(),
                (frame[3] - frame[1]).abs().ceil(),
            ],
            angle,
            extended,
        },
        fonts,
    ))
}

/// 持有本次读取的纯数值，逐批构造 Python 元组，避免整页临时对象与最终字符同时常驻。
#[pyclass(module = "docvortex._native")]
pub struct PdfiumCharacterBatches {
    records: std::vec::IntoIter<Record>,
}

#[pymethods]
impl PdfiumCharacterBatches {
    /// 迭代器仅拥有数值，不拥有 PDFium 句柄或回调。
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    /// 每批只构造上限内的 Python 记录，调用方消费后即可释放这一批临时元组。
    fn __next__(&mut self) -> Option<Vec<Record>> {
        let chunk: Vec<_> = self.records.by_ref().take(RECORD_BATCH_SIZE).collect();
        if chunk.is_empty() {
            None
        } else {
            Some(chunk)
        }
    }
}

/// 保留协议 4 最初的完整列表入口，旧绑定调用方无需改变返回值处理。
#[pyfunction]
pub fn read_pdfium_chars(
    addresses: Vec<usize>,
    handle: usize,
    count: usize,
    extended: bool,
) -> PyResult<(Vec<Record>, Fonts)> {
    read_pdfium_data(addresses, handle, count, extended)
}

/// 同一次 PDFium 调用的结果按数值缓冲保存，随后有界地交给 Python 物化。
#[pyfunction]
#[pyo3(signature=(addresses, handle, count, extended, unicode_fallback=None))]
pub fn read_pdfium_char_batches(
    py: Python<'_>,
    addresses: Vec<usize>,
    handle: usize,
    count: usize,
    extended: bool,
    unicode_fallback: Option<&Bound<'_, PyAny>>,
) -> PyResult<(Py<PdfiumCharacterBatches>, Fonts)> {
    let (mut records, fonts) = read_pdfium_data(addresses, handle, count, extended)?;
    apply_unicode_fallback(py, &mut records, &fonts, unicode_fallback)?;
    Ok((
        Py::new(
            py,
            PdfiumCharacterBatches {
                records: records.into_iter(),
            },
        )?,
        fonts,
    ))
}

/// 按与 Python 解码器相同的白名单识别 Symbol 字体及其子集和常见样式。
fn is_canonical_symbol_font_name(raw_name: &[u8]) -> bool {
    let Ok(name) = std::str::from_utf8(raw_name) else {
        return false;
    };
    let mut name = name.trim();
    if name.as_bytes().get(6) == Some(&b'+')
        && name.as_bytes()[..6].iter().all(u8::is_ascii_uppercase)
    {
        name = name[7..].trim();
    }
    if let Some((base, suffix)) = name.rsplit_once([',', '-']) {
        if [
            "regular",
            "bold",
            "italic",
            "oblique",
            "bolditalic",
            "boldoblique",
            "medium",
            "roman",
        ]
        .iter()
        .any(|style| suffix.trim().eq_ignore_ascii_case(style))
        {
            name = base.trim();
        }
    }
    let normalized = name
        .bytes()
        .filter(|b| !matches!(b, b' ' | b'-'))
        .map(|b| b.to_ascii_lowercase());
    [
        "symbol",
        "symbolmt",
        "symbolps",
        "standardsymbolsl",
        "standardsymbolsps",
    ]
    .iter()
    .any(|font| normalized.clone().eq(font.bytes()))
}

/// 仅为 NUL、符号私用码或符号字体的单字节读数探测，保留几何和源索引。
pub(crate) fn apply_unicode_fallback(
    _py: Python<'_>,
    records: &mut [Record],
    fonts: &Fonts,
    fallback: Option<&Bound<'_, PyAny>>,
) -> PyResult<()> {
    let Some(fallback) = fallback else {
        return Ok(());
    };
    // 每页每种字体只检查一次名称，避免在普通文本的字符循环中重复解析。
    let canonical: Vec<bool> = fonts
        .iter()
        .map(|(name, _)| is_canonical_symbol_font_name(name))
        .collect();
    let symbolic: Vec<bool> = fonts
        .iter()
        .zip(&canonical)
        .map(|((_, flags), canonical)| flags & 4 != 0 || *canonical)
        .collect();
    let indices: Vec<usize> = records
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            // PDF 字体描述符位 3 表示其编码使用符号，普通文字的 ASCII 数字无需读资源。
            let unresolved = r.0 == 0
                || ((0xF020..=0xF0FF).contains(&r.0) && canonical.get(r.4) == Some(&true))
                || (r.0 <= u8::MAX as u32 && symbolic.get(r.4) == Some(&true));
            (unresolved && r.7 != 0 && r.10 == Some(false)).then_some(i)
        })
        .collect();
    if indices.is_empty() {
        return Ok(());
    }
    let replacements: std::collections::HashMap<usize, u32> =
        fallback.call1((&indices,))?.extract()?;
    for (&index, &code) in &replacements {
        if indices.binary_search(&index).is_err()
            || char::from_u32(code).is_none_or(|ch| ch.is_control() || ch == '\u{fffd}')
        {
            return Err(PyValueError::new_err("invalid PDF Unicode fallback result"));
        }
    }
    for (index, code) in replacements {
        records[index].0 = code;
    }
    Ok(())
}

/// 保留持锁和持有 GIL 的同步边界，将纯 Rust 错误转换为已有 Python 异常。
fn read_pdfium_data(
    addresses: Vec<usize>,
    handle: usize,
    count: usize,
    extended: bool,
) -> PyResult<(Vec<Record>, Fonts)> {
    // 安全条件由现有 Python ABI 探测和 pdfium_guard 保证，调用期间不释放 GIL。
    unsafe { docvortex_pdfium::read_characters(addresses, handle, count, extended, None) }.map_err(
        |error| match error {
            ReadError::InvalidInput(message) => PyValueError::new_err(message),
            ReadError::Pdfium(message) => PdfiumReadError::new_err(message),
            ReadError::Allocation(message) => PyMemoryError::new_err(message),
        },
    )
}

/// 用共享 Rust 代理对规则更新自有字符字典，未修改的字符仍复用原对象。
#[pyfunction]
pub fn restore_surrogate_chars<'py>(
    py: Python<'py>,
    chars: &Bound<'py, pyo3::types::PyList>,
    codes: std::collections::HashMap<usize, u32>,
    raw_count: usize,
) -> PyResult<Bound<'py, pyo3::types::PyList>> {
    use docvortex_core::text_snapshot::{surrogate_replacement, SnapshotError};
    use pyo3::exceptions::PyKeyError;
    use pyo3::types::{PyDict, PyList};
    use std::collections::HashSet;
    let output = PyList::empty(py);
    let mut consumed = HashSet::new();
    let ord = py.import("builtins")?.getattr("ord")?;
    for item in chars.iter() {
        let item = item.cast::<PyDict>()?;
        let text = item
            .get_item("char")?
            .unwrap_or_else(|| py.None().into_bound(py));
        let index = item
            .get_item("char_idx")?
            .and_then(|v| v.extract::<usize>().ok());
        if index.is_some_and(|i| consumed.contains(&i)) {
            continue;
        }
        let code = if text.len().unwrap_or(0) == 1 {
            ord.call1((&text,))?.extract::<u32>()?
        } else {
            0
        };
        let suspect = code == 0xfffd || (0xd800..=0xdfff).contains(&code);
        let pair = if suspect {
            if let Some(index) = index.filter(|i| *i < raw_count) {
                let raw = *codes
                    .get(&index)
                    .ok_or_else(|| PyKeyError::new_err(index))?;
                surrogate_replacement(index, raw, raw_count, &codes).map_err(
                    |error| match error {
                        SnapshotError::MissingSource(i) => PyKeyError::new_err(i),
                        SnapshotError::Invalid(message) => PyValueError::new_err(message),
                    },
                )?
            } else {
                None
            }
        } else {
            None
        };
        if let Some((text, source)) = pair {
            let index = index.expect("surrogate index checked");
            if source > index {
                consumed.insert(source);
            }
            let copy = item.copy()?;
            copy.set_item("char", text)?;
            let mut sources = if let Some(value) = item.get_item("source_indices")? {
                value.extract::<Vec<usize>>()?
            } else {
                vec![index]
            };
            sources.push(source);
            sources.sort_unstable();
            sources.dedup();
            copy.set_item("source_indices", pyo3::types::PyTuple::new(py, sources)?)?;
            output.append(copy)?;
        } else if (0xd800..=0xdfff).contains(&code) {
            let copy = item.copy()?;
            copy.set_item("char", "\u{fffd}")?;
            output.append(copy)?;
        } else {
            output.append(item)?;
        }
    }
    Ok(output)
}
