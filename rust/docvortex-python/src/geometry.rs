//! 字符几何与坐标转换绑定，保留 Python 坐标对象复用语义。
// 高频字段名按解释器复用不可变字符串，仍由原 Python 属性和字典操作读取当前状态。

use docvortex_core::extraction;
use docvortex_core::geometry::{self, Box4, Size};
use pyo3::prelude::*;
use pyo3::types::{PyFloat, PyInt, PyList, PyTuple};

use super::conversion::{box_tuple, read_boxes, BoxTuple};

/// 单点与批量 PDFium 字符使用相同的浮点页框坐标变换。
#[pyfunction]
pub(super) fn pdf_point(point: Size, frame: Box4, angle: i32) -> (f64, f64) {
    let [x, y] = extraction::point(point, frame, angle);
    (x, y)
}

/// 单个原始 PDF 矩形与字符扩展框共享四角变换。
#[pyfunction]
pub(super) fn pdf_visual_box(bbox: Box4, frame: Box4, angle: i32) -> Option<BoxTuple> {
    extraction::visual(Some(bbox), frame, angle).map(box_tuple)
}

/// 从原始页框得到展示尺寸，横向旋转时交换宽高。
#[pyfunction]
pub(super) fn pdf_page_size(frame: Box4, angle: i32) -> (f64, f64) {
    extraction::page_size(frame, angle)
}

/// 内容流与 PDFium 对象遍历共用同一矩阵乘法。
#[pyfunction]
pub(super) fn pdf_compose(first: [f64; 6], second: [f64; 6]) -> (f64, f64, f64, f64, f64, f64) {
    let [a, b, c, d, e, f] = extraction::multiply(first, second);
    (a, b, c, d, e, f)
}

/// 将路径点变换到父对象坐标系。
#[pyfunction]
pub(super) fn pdf_apply_matrix(point: (f64, f64), matrix: [f64; 6]) -> (f64, f64) {
    extraction::apply_matrix(point, matrix)
}

/// 标签或 Form 单独读取的控制点也沿用批量遍历的父级裁剪规则。
#[pyfunction]
pub(super) fn pdf_clip_path(
    points: Vec<(f64, f64)>,
    parent: [f64; 6],
    inherited: Option<Box4>,
) -> Option<BoxTuple> {
    extraction::clip_path(points.into_iter(), parent, inherited).map(box_tuple)
}

/// 图像与文字对象的累计视觉裁剪与完整 Path 提取一致。
#[pyfunction]
pub(super) fn pdf_clip_object(
    bbox: BoxTuple,
    clip: Option<Box4>,
    frame: Box4,
    angle: i32,
) -> Option<BoxTuple> {
    docvortex_pdfium::path_evidence::clipped_bbox(bbox, clip, frame, angle)
        .filter(|b| b.2 > b.0 && b.3 > b.1)
}

/// 将合并后的描边按相同容差吸附到页面横纵轴。
#[pyfunction]
pub(super) fn pdf_axis_line(
    start: (f64, f64),
    end: (f64, f64),
    width: f64,
    page_size: (f64, f64),
) -> Option<docvortex_pdfium::path_evidence::Line> {
    docvortex_pdfium::path_evidence::axis_line(start, end, width, page_size)
}

/// 遮挡判定与图形提取共用四角和直边校验，舍入遵循当前解释器。
#[pyfunction]
pub(super) fn pdf_filled_rectangle(
    py: Python<'_>,
    points: Vec<(f64, f64)>,
    segments: Vec<docvortex_pdfium::path_evidence::Segment>,
) -> PyResult<Option<BoxTuple>> {
    let round = py.import("builtins")?.getattr("round")?;
    Ok(docvortex_pdfium::path_evidence::filled_rectangle_bbox(
        &points,
        &segments,
        &|v| super::pdfium::round_three(&round, v),
    ))
}

/// 页面图片与逐字覆盖率共用矩形并集扫描。
#[pyfunction]
pub(super) fn pdf_union_area(py: Python<'_>, boxes: Vec<Box4>) -> PyResult<f64> {
    if boxes.iter().flatten().any(|value| !value.is_finite()) {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "invalid image coverage boxes",
        ));
    }
    Ok(py.detach(|| docvortex_core::classification_visuals::union_area(&boxes)))
}

/// 多框并集与交集只搬运被选中的坐标，保留等值时的整数类型和有符号零。
#[pyfunction]
pub(super) fn box_bounds<'py>(
    py: Python<'py>,
    boxes: &Bound<'py, PyAny>,
    intersect: bool,
) -> PyResult<Option<Bound<'py, PyTuple>>> {
    let mut rows = boxes.try_iter()?;
    let first = rows.next().ok_or_else(|| {
        pyo3::exceptions::PyValueError::new_err("bbox sequence must not be empty")
    })??;
    let mut values: Box4 = first.extract()?;
    let mut sources = [first.clone(), first.clone(), first.clone(), first];
    for row in rows {
        let row = row?;
        let next: Box4 = row.extract()?;
        for i in 0..4 {
            if geometry::prefer_coordinate(i, values[i], next[i], intersect) {
                values[i] = next[i];
                sources[i] = row.clone();
            }
        }
    }
    if intersect && !geometry::nonempty(values) {
        return Ok(None);
    }
    Ok(Some(PyTuple::new(
        py,
        [
            sources[0].get_item(0)?,
            sources[1].get_item(1)?,
            sources[2].get_item(2)?,
            sources[3].get_item(3)?,
        ],
    )?))
}

/// 计算非负矩形面积。
#[pyfunction]
pub(super) fn box_area(bbox: Box4) -> f64 {
    geometry::area(bbox)
}

/// 计算相交面积，供行内匹配设置自己的最小分母。
#[pyfunction]
pub(super) fn box_intersection_area(first: Box4, second: Box4) -> f64 {
    geometry::area(geometry::intersection(first, second))
}

/// 正面积要求双轴分别相交，避免乘法下溢改变结果。
#[pyfunction]
pub(super) fn box_intersects(first: Box4, second: Box4) -> bool {
    geometry::nonempty(geometry::intersection(first, second))
}

/// 按首框或较小框计算覆盖率。
#[pyfunction]
pub(super) fn box_overlap(first: Box4, second: Box4, smaller: bool) -> f64 {
    geometry::overlap(first, second, smaller)
}

/// 按水平或垂直方向返回重叠长度或相对比例。
#[pyfunction]
pub(super) fn box_axis_overlap(first: Box4, second: Box4, vertical: bool, relative: bool) -> f64 {
    geometry::axis_overlap(first, second, usize::from(vertical), relative)
}

/// 计算矩形中心，保持原坐标单位。
#[pyfunction]
pub(super) fn box_center(bbox: Box4) -> (f64, f64) {
    geometry::center(bbox).into()
}

/// 判断点是否在含边界的矩形内。
#[pyfunction]
pub(super) fn box_contains(bbox: Box4, point: Size) -> bool {
    geometry::contains(bbox, point)
}

/// 正向局部坐标通过同一旋转内核返回页面。
#[pyfunction]
pub(super) fn unrotate_box(bbox: Box4, size: Size, angle: i32) -> BoxTuple {
    box_tuple(geometry::inverse(bbox, size, angle))
}

/// 字符框使用页面顺时针旋转方向，并保留退化框。
#[pyfunction]
pub(super) fn rotate_character_box(bbox: Box4, size: Size, angle: i32) -> BoxTuple {
    box_tuple(geometry::ordered(geometry::rotate(
        bbox,
        size,
        360 - angle.rem_euclid(360),
    )))
}

/// 将页面或表格中的矩形旋转到正向坐标。
#[pyfunction]
pub(super) fn rotate_box(bbox: Box4, size: Size, angle: i32) -> BoxTuple {
    box_tuple(geometry::rotate(bbox, size, angle))
}

/// 将基线原点旋转到正向坐标。
#[pyfunction]
pub(super) fn rotate_origin(point: Size, size: Size, angle: i32) -> (f64, f64) {
    let [x, y] = geometry::rotate_point(point, size, angle);
    (x, y)
}

/// 与批量字符几何使用完全相同的端点及有限性检查。
#[pyfunction]
pub(super) fn normalize_box(bbox: &Bound<'_, PyAny>, strict: bool) -> Option<BoxTuple> {
    geometry::normalize(super::conversion::read_box(bbox), strict).map(box_tuple)
}

/// 已归一化的页面矩形仅裁剪，不再重排端点。
#[pyfunction]
pub(super) fn clip_box(bbox: Box4, size: Size) -> Option<BoxTuple> {
    geometry::clip(Some(bbox), size).map(box_tuple)
}

/// 一次消费整行锚点，不回传重复坐标，只返回合格相邻对的统计量。
#[pyfunction]
pub(super) fn anchor_pairs(
    py: Python<'_>,
    records: Vec<(usize, Box4, Box4, Size, f64)>,
    positive_source: bool,
) -> Option<Vec<(usize, f64, f64, bool)>> {
    py.detach(move || geometry::anchor_pairs(records, positive_source))
}

/// 批量替代逐字符框转换，只在边界持有 Python 对象。
#[pyfunction]
pub(super) fn normalize_boxes(
    py: Python<'_>,
    values: &Bound<'_, PyList>,
    strict: bool,
) -> PyResult<Vec<Option<BoxTuple>>> {
    let values = read_boxes(values);
    Ok(py.detach(move || {
        values
            .into_iter()
            .map(|b| geometry::normalize(b, strict).map(box_tuple))
            .collect()
    }))
}

/// 一次完成整行裁剪、旋转、字距统计与分组；结果保留源范围。
#[pyfunction]
pub(super) fn visual_runs(
    py: Python<'_>,
    raw: &Bound<'_, PyList>,
    overrides: &Bound<'_, PyList>,
    flags: Vec<u8>,
    size: Size,
    angle: i32,
) -> PyResult<Vec<(usize, usize, Option<BoxTuple>)>> {
    let raw = read_boxes(raw);
    let overrides = read_boxes(overrides);
    if raw.len() != overrides.len() || raw.len() != flags.len() {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "geometry batch lengths differ",
        ));
    }
    Ok(py.detach(move || {
        geometry::visual_runs(raw, overrides, flags, size, angle)
            .into_iter()
            .map(|(a, b, c)| (a, b, c.map(box_tuple)))
            .collect()
    }))
}

/// 为未改变的坐标复用已有 Python 浮点对象，避免 canonical 样本复制整本坐标。
pub(super) fn shared_coordinates<'py, const N: usize>(
    py: Python<'py>,
    values: [f64; N],
    candidates: &[Bound<'py, PyAny>],
) -> PyResult<Bound<'py, PyAny>> {
    let mut output = Vec::with_capacity(N);
    for (index, value) in values.into_iter().enumerate() {
        let mut shared = None;
        for candidate in candidates {
            // 只读取普通传输容器；特殊输入已由原校验器处理，不再次触发用户方法。
            if !candidate.is_exact_instance_of::<PyList>()
                && !candidate.is_exact_instance_of::<PyTuple>()
            {
                continue;
            }
            if let Ok(item) = candidate.get_item(index) {
                if item.is_exact_instance_of::<PyFloat>()
                    && item.extract::<f64>()?.to_bits() == value.to_bits()
                {
                    shared = Some(item);
                    break;
                }
            }
        }
        output.push(shared.unwrap_or_else(|| PyFloat::new(py, value).into_any()));
    }
    Ok(PyTuple::new(py, output)?.into_any())
}

/// 接受整数及浮点坐标，缺失几何不参与对应字符的统计。
pub(super) fn plain_coordinates<const N: usize>(
    value: &Bound<'_, PyAny>,
) -> Option<Option<[f64; N]>> {
    if value.is_none() {
        return Some(None);
    }
    if (!value.is_exact_instance_of::<PyList>() && !value.is_exact_instance_of::<PyTuple>())
        || value.len().ok()? != N
    {
        return None;
    }
    let mut result = [0.0; N];
    for (index, number) in result.iter_mut().enumerate() {
        let item = value.get_item(index).ok()?;
        if !item.is_exact_instance_of::<PyFloat>() && !item.is_exact_instance_of::<PyInt>() {
            return None;
        }
        *number = item.extract::<f64>().ok()?;
        if !number.is_finite() {
            return None;
        }
    }
    Some(Some(result))
}

/// 每行只接收一份保序记录，融合普通数值校验及既有源框选择、裁剪和旋转。
#[pyfunction]
pub(super) fn source_rows_plain<'py>(
    py: Python<'py>,
    records: &Bound<'py, PyList>,
    size: Size,
    angle: i32,
) -> PyResult<Option<Bound<'py, PyList>>> {
    let mut rows = Vec::with_capacity(records.len());
    let mut originals = Vec::with_capacity(records.len());
    for record in records.iter() {
        if !record.is_exact_instance_of::<PyTuple>() || record.len()? != 6 {
            return Ok(None);
        }
        let position = record.get_item(0)?;
        if !position.is_exact_instance_of::<PyInt>() || position.extract::<usize>().is_err() {
            return Ok(None);
        }
        let raw = record.get_item(1)?;
        let side = record.get_item(2)?;
        let tight = record.get_item(3)?;
        let origin = record.get_item(4)?;
        let rotation = record.get_item(5)?;
        let (Some(r), Some(s), Some(t), Some(o)) = (
            plain_coordinates::<4>(&raw),
            plain_coordinates::<4>(&side),
            plain_coordinates::<4>(&tight),
            plain_coordinates::<2>(&origin),
        ) else {
            return Ok(None);
        };
        if !rotation.is_exact_instance_of::<PyFloat>() {
            return Ok(None);
        }
        let rotation = rotation.extract::<f64>()?;
        if !rotation.is_finite() {
            return Ok(None);
        }
        rows.push((r, s, t, o, rotation));
        originals.push((position, raw, side, tight, origin));
    }
    let prepared = py.detach(move || geometry::source_rows(rows, size, angle));
    let output = PyList::empty(py);
    for ((position, raw, side, tight, origin), row) in originals.into_iter().zip(prepared) {
        if let Some((s, t, o, ls, lt, lo)) = row {
            let source = shared_coordinates(py, s, &[raw, side])?;
            let tight = shared_coordinates(py, t, &[tight])?;
            let origin = shared_coordinates(py, o, &[origin])?;
            let local_source = if angle == 0 {
                source.clone()
            } else {
                shared_coordinates(py, ls, &[])?
            };
            let local_tight = if angle == 0 {
                tight.clone()
            } else {
                shared_coordinates(py, lt, &[])?
            };
            let local_origin = if angle == 0 {
                origin.clone()
            } else {
                shared_coordinates(py, lo, &[])?
            };
            let values = PyTuple::new(
                py,
                [
                    source,
                    tight,
                    origin,
                    local_source,
                    local_tight,
                    local_origin,
                ],
            )?;
            output.append(PyTuple::new(py, [position, values.into_any()])?)?;
        }
    }
    Ok(Some(output))
}

/// 普通字符只读打包，Unicode 分类在每个不同字符串上沿用 Python；不缓存可变字符或页面几何。
#[pyfunction]
pub(super) fn plain_source_records_owned<'py>(
    py: Python<'py>,
    chars: &Bound<'py, PyAny>,
    tight: &Bound<'py, PyAny>,
    loose: &Bound<'py, PyAny>,
    origins: &Bound<'py, PyAny>,
    anchors_only: bool,
    anchor: &Bound<'py, PyAny>,
    box_type: &Bound<'py, PyAny>,
) -> PyResult<Option<Bound<'py, PyList>>> {
    use pyo3::types::{PyDict, PyString};
    if !chars.is_exact_instance_of::<PyList>()
        || !tight.is_exact_instance_of::<PyDict>()
        || !loose.is_exact_instance_of::<PyDict>()
        || !origins.is_exact_instance_of::<PyDict>()
    {
        return Ok(None);
    }
    let chars = chars.cast::<PyList>()?;
    let tight = tight.cast::<PyDict>()?;
    let loose = loose.cast::<PyDict>()?;
    let origins = origins.cast::<PyDict>()?;
    let mut features = std::collections::HashMap::<String, bool>::new();
    let records = PyList::empty(py);
    for (position, char) in chars.iter().enumerate() {
        let Ok(char) = char.cast_exact::<PyDict>() else {
            return Ok(None);
        };
        let Some(text) = char.get_item(pyo3::intern!(char.py(), "char"))? else {
            return Ok(None);
        };
        let Some(index) = char.get_item(pyo3::intern!(char.py(), "char_idx"))? else {
            return Ok(None);
        };
        if !text.is_exact_instance_of::<PyString>() || !index.is_exact_instance_of::<PyInt>() {
            return Ok(None);
        }
        let Ok(key) = text.extract::<String>() else {
            return Ok(None);
        };
        let selected = if let Some(&selected) = features.get(&key) {
            selected
        } else {
            let selected = if anchors_only {
                anchor.call1((&text,))?.extract::<bool>()?
            } else {
                !key.is_empty()
                    && text.call_method0("isprintable")?.extract::<bool>()?
                    && !text.call_method0("isspace")?.extract::<bool>()?
            };
            features.insert(key, selected);
            selected
        };
        if !selected {
            continue;
        }
        let raw_rotation = char
            .get_item(pyo3::intern!(char.py(), "rotation"))?
            .unwrap_or_else(|| py.None().into_bound(py));
        let rotation = if raw_rotation.is_none() {
            0.0
        } else {
            raw_rotation.extract::<f64>()?
        };
        let raw = raw_source_box(
            py,
            char.get_item(pyo3::intern!(char.py(), "bbox"))?,
            box_type,
        )?;
        let side = if rotation.abs() > 1e-9 || !rotation.is_finite() {
            raw_source_box(py, loose.get_item(&index)?, box_type)?
        } else {
            py.None().into_bound(py)
        };
        let tight = raw_source_box(py, tight.get_item(&index)?, box_type)?;
        let origin = origins
            .get_item(&index)?
            .unwrap_or_else(|| py.None().into_bound(py));
        records.append((
            position,
            raw,
            side,
            tight,
            origin,
            if rotation == 0.0 { 0.0 } else { rotation },
        ))?;
    }
    Ok(Some(records))
}

/// 展开自有 Bbox，保留行记录中已经存在的坐标对象。
fn raw_source_box<'py>(
    py: Python<'py>,
    value: Option<Bound<'py, PyAny>>,
    box_type: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyAny>> {
    let value = value.unwrap_or_else(|| py.None().into_bound(py));
    if value.get_type().is(box_type) {
        value.getattr(pyo3::intern!(value.py(), "bbox"))
    } else {
        Ok(value)
    }
}
