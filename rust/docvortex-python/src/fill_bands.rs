//! 在当前表格构建中复用原生填充框，框的筛选、去重与分组只在核心计算一次。
use pyo3::prelude::*;

#[pyclass(frozen)]
pub(super) struct NativeFillBands {
    boxes: Vec<[f64; 4]>,
}

#[pymethods]
impl NativeFillBands {
    /// 创建与页面对象生命周期无关的只读填充框快照。
    #[new]
    fn new(boxes: Vec<[f64; 4]>) -> Self {
        Self { boxes }
    }

    /// 每个候选都使用原始填充框顺序，不跨不同表格边界复用结果。
    fn count(&self, py: Python<'_>, rule: [f64; 4], em: f64) -> usize {
        py.detach(|| docvortex_core::table_candidates::repeated_fill_bands(&self.boxes, rule, em))
    }
}
