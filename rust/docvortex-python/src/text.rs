//! 可独立用于文字归属和方向判断的页面文字快照。
use crate::sdk::err;
use docvortex::pdf::{Box4, PdfPageTextGeometry, PdfTextSnapshot};
use docvortex_common::unicode;
use docvortex_core::text_assignment as assignment;
use pyo3::{
    prelude::*,
    types::{PyDict, PyList},
};
use serde_json::json;
use std::collections::HashSet;

#[pyclass(frozen, weakref, module = "docvortex._native")]
pub struct TextOwner {
    snapshot: PdfTextSnapshot,
    visible: bool,
    geometry: std::sync::OnceLock<PdfPageTextGeometry>,
}
impl TextOwner {
    /// 持有自有文字层，只有首次请求几何时才展开字形对象。
    pub fn new(snapshot: PdfTextSnapshot, visible: bool) -> Self {
        Self {
            snapshot,
            visible,
            geometry: std::sync::OnceLock::new(),
        }
    }
    /// 缓存同一个可见性选择下的原生侧表。
    fn geometry(&self) -> &PdfPageTextGeometry {
        self.geometry.get_or_init(|| self.snapshot.text_geometry())
    }
}
#[pymethods]
impl TextOwner {
    /// 返回真实字符数、字体数、扩展几何开关和可见性。
    fn info(&self) -> (usize, usize, bool, bool) {
        let chars = &self.geometry().chars;
        let fonts = chars
            .iter()
            .map(|c| {
                (
                    &c.font.name,
                    c.font.flags,
                    c.font.size.to_bits(),
                    c.font.weight,
                )
            })
            .collect::<HashSet<_>>();
        (chars.len(), fonts.len(), true, self.visible)
    }
    /// 原始页字符数不受可见性或去重影响。
    fn raw_char_count(&self) -> usize {
        self.snapshot.raw_char_count()
    }
    /// 保留 PDFium 的原始字符索引。
    #[getter]
    fn unicode_map_error_indices(&self) -> Vec<usize> {
        self.snapshot
            .unicode_map_error_indices()
            .iter()
            .copied()
            .collect()
    }
    /// 仅返回方向判断需要的文本段、矩形和旋转角。
    #[pyo3(signature=(height_threshold=0.7,distance=0.1))]
    fn get_line_summaries<'py>(
        &self,
        py: Python<'py>,
        height_threshold: f64,
        distance: f64,
    ) -> PyResult<Bound<'py, PyList>> {
        let lines = py
            .detach(|| self.snapshot.get_lines(height_threshold, distance))
            .map_err(err)?;
        let out = PyList::empty(py);
        for line in lines {
            let item = PyDict::new(py);
            let [x, y, r, b] = line.bbox.0;
            item.set_item("bbox", (x, y, r, b))?;
            item.set_item("rotation", line.rotation)?;
            let spans = PyList::empty(py);
            for span in line.spans {
                let value = PyDict::new(py);
                value.set_item("text", span.text)?;
                spans.append(value)?;
            }
            item.set_item("spans", spans)?;
            out.append(item)?;
        }
        Ok(out)
    }
    /// 提供独立的可编辑几何副本，文字快照本身不变。
    fn materialize_geometry<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let payload = py
            .import("json")?
            .call_method1("loads", (json!(self.geometry()).to_string(),))?;
        py.import("docvortex.document.pdf._document")?
            .call_method1("_geometry", (payload,))
    }
    /// 仅直角字形使用原生跨度匹配，倾斜水印仍由调用方决定。
    fn supports_span_matching(&self) -> bool {
        self.geometry().chars.iter().all(|c| {
            let degrees = c.rotation.to_degrees();
            [0., 90., 180., 270., 360.]
                .iter()
                .any(|a| (degrees - a).abs() < 0.1)
        })
    }
    /// 用自有字形及调用者的标点配置完成文本区间分配。
    #[pyo3(signature=(span_bboxes,median_height,stop_flags,start_flags,height_ratio,break_flags=None))]
    #[allow(clippy::too_many_arguments)]
    fn assign_spans(
        &self,
        py: Python<'_>,
        span_bboxes: Vec<Box4>,
        median_height: f64,
        stop_flags: Vec<String>,
        start_flags: Vec<String>,
        height_ratio: f64,
        break_flags: Option<Vec<String>>,
    ) -> Option<Vec<Option<usize>>> {
        if !self.supports_span_matching()
            || !median_height.is_finite()
            || !height_ratio.is_finite()
            || !span_bboxes.iter().flatten().all(|x| x.is_finite())
        {
            return None;
        }
        let geometry = self.geometry();
        py.detach(move || {
            let chars = geometry
                .chars
                .iter()
                .map(|c| {
                    let mut flags = 0;
                    if !c.text.is_empty() && c.text.chars().all(unicode::is_space) {
                        flags |= assignment::SPACE;
                    }
                    if c.text.chars().count() == 1
                        && c.text
                            .chars()
                            .next()
                            .is_some_and(|v| unicode::category(v).starts_with('P'))
                    {
                        flags |= assignment::PUNCTUATION;
                    }
                    if stop_flags.contains(&c.text) {
                        flags |= assignment::STOP;
                    }
                    if start_flags.contains(&c.text) {
                        flags |= assignment::START;
                    }
                    if break_flags
                        .as_ref()
                        .map_or(matches!(c.text.as_str(), "\r" | "\n"), |b| {
                            b.contains(&c.text)
                        })
                    {
                        flags |= assignment::BREAK;
                    }
                    assignment::Character {
                        bbox: c.bbox.0,
                        tight: geometry.tight_bboxes.get(&c.char_idx).copied(),
                        flags,
                    }
                })
                .collect::<Vec<_>>();
            Some(assignment::assign(
                &chars,
                &span_bboxes,
                median_height,
                height_ratio,
            ))
        })
    }
}
