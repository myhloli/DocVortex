//! 自有文档入口：坐标与统计在 Rust 连续执行，按后续规则需要决定是否物化字符。
// 高频字段名按解释器复用不可变字符串，仍由原 Python 属性和字典操作读取当前状态。
use super::geometry::{plain_coordinates, shared_coordinates};
use docvortex_core::{
    geometry::{self, Box4, Size},
    geometry_lines::{self, World},
    geometry_runs::{self, Sample},
    geometry_style::{Document, Result},
};
use pyo3::{
    exceptions::PyValueError,
    prelude::*,
    types::{PyBool, PyDict, PyFloat, PyInt, PyList, PySet, PyTuple},
};

struct Frame {
    source: Box4,
    legacy: Option<Box4>,
    size: Size,
    tight: Box4,
    origin: Size,
    angle: i32,
    line: usize,
    owners: [Py<PyAny>; 4],
    char_index: Py<PyAny>,
    text: Py<PyAny>,
    font_size: Py<PyAny>,
}

#[pyclass(module = "docvortex._native")]
pub(super) struct NativeStyleDocument {
    document: Option<Document>,
    with_samples: bool,
    frames: Vec<Frame>,
    lines: Vec<Py<PyAny>>,
}

#[pymethods]
impl NativeStyleDocument {
    /// 新建单次消费的自有文档；仅布局分支保留最终物化所需的 Python 来源对象。
    #[new]
    #[pyo3(signature = (with_samples=false))]
    fn new(with_samples: bool) -> Self {
        Self {
            document: Some(Document::default()),
            with_samples,
            frames: Vec::new(),
            lines: Vec::new(),
        }
    }

    /// 融合原始框选择、裁剪与旋转，仅把有效位置索引送给字体编码回调。
    #[pyo3(signature = (records, size, angle, page, source, height, metadata, line=None))]
    fn add_line(
        &mut self,
        py: Python<'_>,
        records: &Bound<'_, PyList>,
        size: Size,
        angle: i32,
        page: i64,
        source: i64,
        height: f64,
        metadata: &Bound<'_, PyAny>,
        line: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<bool> {
        let document = self
            .document
            .as_mut()
            .ok_or_else(|| PyValueError::new_err("geometry document already consumed"))?;
        if !height.is_finite() || size.iter().any(|v| !v.is_finite()) {
            return Ok(false);
        }
        if self.with_samples && line.is_none() {
            return Err(PyValueError::new_err("layout document requires line owner"));
        }
        let mut rows = Vec::with_capacity(records.len());
        let mut positions = Vec::with_capacity(records.len());
        let mut owners = Vec::new();
        let mut raw_sources = Vec::new();
        for record in records.iter() {
            let Ok(record) = record.cast_exact::<PyTuple>() else {
                return Ok(false);
            };
            if record.len() != 6 {
                return Ok(false);
            }
            let position = record.get_item(0)?;
            if !position.is_exact_instance_of::<PyInt>() {
                return Ok(false);
            }
            let Ok(position) = position.extract::<i64>() else {
                return Ok(false);
            };
            if position < 0 {
                return Ok(false);
            }
            let raw = record.get_item(1)?;
            let side = record.get_item(2)?;
            let tight = record.get_item(3)?;
            let origin = record.get_item(4)?;
            let (Some(r), Some(s), Some(t), Some(o)) = (
                plain_coordinates::<4>(&raw),
                plain_coordinates::<4>(&side),
                plain_coordinates::<4>(&tight),
                plain_coordinates::<2>(&origin),
            ) else {
                return Ok(false);
            };
            let rotation = record.get_item(5)?;
            if !rotation.is_exact_instance_of::<PyFloat>() {
                return Ok(false);
            }
            let rotation = rotation.extract::<f64>()?;
            if !rotation.is_finite() {
                return Ok(false);
            }
            if self.with_samples {
                raw_sources.push(r);
                owners.push(Some([
                    raw.unbind(),
                    side.unbind(),
                    tight.unbind(),
                    origin.unbind(),
                ]));
            }
            positions.push(position);
            rows.push((r, s, t, o, rotation));
        }
        let prepared = py.detach(move || geometry::source_rows(rows, size, angle));
        let rows: Vec<_> = positions
            .into_iter()
            .zip(prepared)
            .enumerate()
            .filter_map(|(index, (position, row))| row.map(|r| (index, position, r)))
            .collect();
        if rows.is_empty() {
            return Ok(true);
        }
        let positions: Vec<_> = rows.iter().map(|r| r.1).collect();
        let data = metadata.call1((positions,))?;
        // 字体回调在执行自定义转换前可明确拒绝；其他异常不拦截。
        if data.is_none() {
            return Ok(false);
        }
        let (encoded, mut labels) = if self.with_samples {
            let values: Vec<(usize, f64, bool, Py<PyAny>, Py<PyAny>)> = data.extract()?;
            let mut encoded = Vec::with_capacity(values.len());
            let mut labels = Vec::with_capacity(values.len());
            for (index, (run, size, anchor, char_index, text)) in values.into_iter().enumerate() {
                let raw_size = data.get_item(index)?.get_item(1)?;
                let raw_size = if raw_size.is_exact_instance_of::<PyFloat>() {
                    raw_size.unbind()
                } else {
                    PyFloat::new(py, size).into_any().unbind()
                };
                encoded.push((run, size, anchor));
                labels.push((char_index, text, raw_size));
            }
            (encoded, labels)
        } else {
            (data.extract::<Vec<(usize, f64, bool)>>()?, Vec::new())
        };
        if encoded.len() != rows.len() {
            return Err(PyValueError::new_err("geometry metadata count differs"));
        }
        if encoded.iter().any(|v| !v.1.is_finite()) {
            return Ok(false);
        }
        let line_index = self.lines.len();
        if let Some(line) = line {
            if self.with_samples {
                self.lines.push(line.clone().unbind());
            }
        }
        let mut records = Vec::with_capacity(rows.len());
        let mut labels = labels.drain(..);
        for ((index, position, row), (run, font_size, anchor)) in rows.into_iter().zip(encoded) {
            if self.with_samples {
                let (char_index, text, raw_size) = labels.next().unwrap();
                self.frames.push(Frame {
                    source: row.0,
                    legacy: raw_sources[index],
                    size,
                    tight: row.1,
                    origin: row.2,
                    angle,
                    line: line_index,
                    owners: owners[index].take().unwrap(),
                    char_index,
                    text,
                    font_size: raw_size,
                });
            }
            records.push(Sample {
                run,
                position,
                source: row.3,
                tight: row.4,
                origin: row.5,
                size: font_size,
                anchor,
            });
        }
        document.append(page, source, height, records);
        Ok(true)
    }

    /// 样式分支只导出最终摘要；重复结束或继续追加明确报错。
    fn finish(&mut self, py: Python<'_>, families: Vec<usize>) -> PyResult<Option<Result>> {
        let document = self
            .document
            .take()
            .ok_or_else(|| PyValueError::new_err("geometry document already consumed"))?;
        self.frames.clear();
        self.lines.clear();
        Ok(py.detach(move || document.finish(families)))
    }

    /// 布局分支连续完成样式及来源恢复，再仅物化一次最终样本和 run。
    #[pyo3(signature = (families, keys, sample_type, run_type, on_ready=None, with_metrics=false, compensated=false))]
    fn finish_layout<'py>(
        &mut self,
        py: Python<'py>,
        families: Vec<usize>,
        keys: &Bound<'py, PyList>,
        sample_type: &Bound<'py, PyAny>,
        run_type: &Bound<'py, PyAny>,
        on_ready: Option<&Bound<'py, PyAny>>,
        with_metrics: bool,
        compensated: bool,
    ) -> PyResult<Option<Bound<'py, PyAny>>> {
        let document = self
            .document
            .take()
            .ok_or_else(|| PyValueError::new_err("geometry document already consumed"))?;
        let mut frames = std::mem::take(&mut self.frames);
        let lines = std::mem::take(&mut self.lines);
        let legacy = frames.iter().map(|f| (f.legacy, f.size, f.angle)).collect();
        let world = if with_metrics {
            let mut flags = Vec::with_capacity(lines.len());
            for line in &lines {
                let line = line.bind(py);
                let canonical = !line
                    .getattr(pyo3::intern!(line.py(), "formula_candidate_only"))?
                    .extract::<bool>()?
                    && !line
                        .getattr(pyo3::intern!(line.py(), "compact_formula_cluster"))?
                        .extract::<bool>()?;
                let y_eligible = canonical
                    && line
                        .getattr(pyo3::intern!(line.py(), "angle"))?
                        .extract::<i32>()?
                        == 0
                    && !line
                        .getattr(pyo3::intern!(line.py(), "restored_inline_cluster"))?
                        .extract::<bool>()?;
                flags.push((canonical, y_eligible));
            }
            frames
                .iter()
                .map(|f| World {
                    tight: f.tight,
                    canonical: flags[f.line].0,
                    y_eligible: flags[f.line].1,
                })
                .collect()
        } else {
            Vec::new()
        };
        let result = py.detach(move || {
            let prepared = document.prepare(&families, Some(legacy))?;
            let summary = if with_metrics {
                Some((
                    geometry_lines::summarize(&prepared, &world, compensated)?,
                    docvortex_core::geometry_style::reports(&prepared.runs, &prepared.style),
                ))
            } else {
                None
            };
            Some((prepared, summary))
        });
        let Some((prepared, summary)) = result else {
            return Ok(None);
        };
        if frames.len() != prepared.samples.len() {
            return Ok(None);
        }
        let needs_samples = summary.as_ref().is_none_or(|(metrics, _)| {
            metrics.2 || prepared.runs.iter().any(|r| r.strong || r.sibling)
        });
        for (frame, restored) in frames.iter_mut().zip(&prepared.restored) {
            if let Some(source) = restored {
                frame.source = *source;
            }
        }
        let inflated = PySet::empty(py)?;
        let mut flags = vec![false; prepared.runs.len()];
        for index in &prepared.style.inflated {
            inflated.add(keys.get_item(*index)?)?;
            flags[*index] = true;
        }
        let scales = PyDict::new(py);
        for (index, scale) in &prepared.style.scales {
            scales.set_item(prepared.line_keys[*index], *scale)?;
        }
        // 接受原生输入后先释放无用侧表，再创建布局对象，限制瞬时存活量和 GC 扫描。
        if let Some(on_ready) = on_ready {
            on_ready.call0()?;
        }
        let samples = PyList::empty(py);
        if needs_samples {
            for ((sample, metadata), frame) in
                prepared.samples.iter().zip(&prepared.metadata).zip(frames)
            {
                let [raw, side, tight, origin] = frame.owners;
                let source = shared_coordinates(
                    py,
                    frame.source,
                    &[raw.into_bound(py), side.into_bound(py)],
                )?;
                let tight = shared_coordinates(py, frame.tight, &[tight.into_bound(py)])?;
                let origin = shared_coordinates(py, frame.origin, &[origin.into_bound(py)])?;
                let (local_source, local_tight, local_origin) = if frame.angle == 0 {
                    (source.clone(), tight.clone(), origin.clone())
                } else {
                    (
                        shared_coordinates(py, sample.source, &[])?,
                        shared_coordinates(py, sample.tight, &[])?,
                        shared_coordinates(py, sample.origin, &[])?,
                    )
                };
                let fields = PyTuple::new(
                    py,
                    [
                        metadata.page.into_pyobject(py)?.into_any(),
                        lines[frame.line].bind(py).clone(),
                        sample.position.into_pyobject(py)?.into_any(),
                        frame.char_index.into_bound(py),
                        frame.text.into_bound(py),
                        source,
                        tight,
                        origin,
                        local_source,
                        local_tight,
                        local_origin,
                        keys.get_item(sample.run)?,
                        frame.font_size.into_bound(py),
                        PyBool::new(py, sample.anchor).to_owned().into_any(),
                    ],
                )?;
                samples.append(sample_type.call1(fields)?)?;
            }
        }
        let by_line = PyDict::new(py);
        if needs_samples {
            for (key, indices) in prepared.line_keys.into_iter().zip(prepared.lines) {
                let members = PyList::empty(py);
                for index in indices {
                    members.append(samples.get_item(index)?)?;
                }
                by_line.set_item(key, members)?;
            }
        }
        let runs = if needs_samples {
            materialize_runs(py, &samples, keys, prepared.runs, &flags, run_type)?
        } else {
            PyDict::new(py)
        };
        if let Some(summary) = summary {
            Ok(Some(
                (samples, by_line, runs, inflated, scales, summary)
                    .into_pyobject(py)?
                    .into_any(),
            ))
        } else {
            Ok(Some(
                (samples, by_line, runs, inflated, scales)
                    .into_pyobject(py)?
                    .into_any(),
            ))
        }
    }
}

/// 已冻结的普通字符字体与文字特征只读一次，编码 run 时不为每字符重复调用 Python 字体转换。
#[pyfunction]
pub(super) fn owned_font_run_metadata<'py>(
    py: Python<'py>,
    chars: &Bound<'py, PyList>,
    positions: Vec<usize>,
    angle: i32,
    run_ids: &Bound<'py, PyDict>,
    run_keys: &Bound<'py, PyList>,
    font_metadata: &Bound<'py, PyAny>,
    script_group: &Bound<'py, PyAny>,
    run_key: &Bound<'py, PyAny>,
    anchor_text: &Bound<'py, PyAny>,
    layout: bool,
) -> PyResult<Option<Bound<'py, PyList>>> {
    use pyo3::types::PyString;
    use std::collections::HashMap;
    if !chars.is_exact_instance_of::<PyList>()
        || !run_ids.is_exact_instance_of::<PyDict>()
        || !run_keys.is_exact_instance_of::<PyList>()
    {
        return Ok(None);
    }
    let mut fonts = Vec::<Bound<'py, PyDict>>::new();
    let mut font_ids = HashMap::new();
    let mut rows = Vec::new();
    for position in positions {
        if position >= chars.len() {
            return Ok(None);
        }
        let char = chars.get_item(position)?;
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
        let font = char.get_item(pyo3::intern!(char.py(), "font"))?;
        let identity = font
            .as_ref()
            .filter(|font| !font.is_none())
            .map_or(0, |font| font.as_ptr() as usize);
        let font_id = if let Some(&id) = font_ids.get(&identity) {
            id
        } else {
            let font = if let Some(font) = font.filter(|font| !font.is_none()) {
                let Ok(font) = font.cast_into_exact::<PyDict>() else {
                    return Ok(None);
                };
                font
            } else {
                PyDict::new(py)
            };
            // 只接受不会调用用户转换的内置字段，全部核验完成之后才执行标准特征回调。
            for name in ["name", "size", "flags", "weight"] {
                if let Some(value) = font.get_item(name)? {
                    if !value.is_none()
                        && !value.is_exact_instance_of::<PyString>()
                        && !value.is_exact_instance_of::<PyFloat>()
                        && !value.is_exact_instance_of::<PyInt>()
                        && !value.is_exact_instance_of::<PyBool>()
                    {
                        return Ok(None);
                    }
                }
            }
            let id = fonts.len();
            fonts.push(font);
            font_ids.insert(identity, id);
            id
        };
        rows.push((font_id, key, text, index));
    }
    let mut metadata = Vec::new();
    for font in fonts {
        let result = font_metadata.call1((font,))?;
        let Ok(result) = result.cast_into_exact::<PyTuple>() else {
            return Ok(None);
        };
        if result.len() != 4 {
            return Ok(None);
        }
        let size = result.get_item(1)?.extract::<f64>()?;
        if !size.is_finite() {
            return Ok(None);
        }
        metadata.push((result, size));
    }
    let mut features = HashMap::<String, (String, bool)>::new();
    let mut encoded = HashMap::<(usize, String), usize>::new();
    let output = PyList::empty(py);
    for (font, key, text, index) in rows {
        let (script, anchor) = if let Some(value) = features.get(&key) {
            value.clone()
        } else {
            let value = (
                script_group.call1((&text,))?.extract::<String>()?,
                anchor_text.call1((&text,))?.extract::<bool>()?,
            );
            features.insert(key, value.clone());
            value
        };
        let id = if let Some(&id) = encoded.get(&(font, script.clone())) {
            id
        } else {
            let values = &metadata[font].0;
            let key = run_key.call1((
                values.get_item(0)?,
                values.get_item(1)?,
                values.get_item(2)?,
                values.get_item(3)?,
                angle,
                &script,
            ))?;
            let id = if let Some(id) = run_ids.get_item(&key)? {
                id.extract::<usize>()?
            } else {
                let id = run_keys.len();
                run_ids.set_item(&key, id)?;
                run_keys.append(&key)?;
                id
            };
            encoded.insert((font, script), id);
            id
        };
        if layout {
            output.append((id, metadata[font].1, anchor, index, text))?;
        } else {
            output.append((id, metadata[font].1, anchor))?;
        }
    }
    Ok(Some(output))
}

/// 为最终 run 生成兼容对象，成员保持为同一批 Python 样本的引用。
fn materialize_runs<'py>(
    py: Python<'py>,
    samples: &Bound<'py, PyList>,
    keys: &Bound<'py, PyList>,
    runs: Vec<geometry_runs::Run>,
    inflated_flags: &[bool],
    run_type: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyDict>> {
    let output = PyDict::new(py);
    for (index, run) in runs.into_iter().enumerate() {
        let key = keys.get_item(index)?;
        let object = run_type.call1((&key,))?;
        let members = PyList::empty(py);
        for index in run.members {
            members.append(samples.get_item(index)?)?;
        }
        object.setattr(pyo3::intern!(py, "samples"), members)?;
        object.setattr(pyo3::intern!(py, "pair_ratios"), run.ratios)?;
        object.setattr(pyo3::intern!(py, "pair_overlaps"), run.overlaps)?;
        object.setattr(pyo3::intern!(py, "advances"), run.advances)?;
        object.setattr(pyo3::intern!(py, "tight_left_bearings"), run.bearings)?;
        object.setattr(pyo3::intern!(py, "median_advance"), run.median_advance)?;
        object.setattr(
            pyo3::intern!(py, "median_tight_left_bearing"),
            run.median_bearing,
        )?;
        object.setattr(pyo3::intern!(py, "strong_x_bad"), run.strong)?;
        object.setattr(pyo3::intern!(py, "sibling_x_bad"), run.sibling)?;
        if inflated_flags[index] {
            object.setattr(pyo3::intern!(py, "style_y_bad"), true)?;
        }
        output.set_item(key, object)?;
    }
    Ok(output)
}
