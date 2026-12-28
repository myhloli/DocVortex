//! 本次表格构建的几何锚点与严格前缀状态；不保存最终表格认领结果。
use docvortex_core::columns::Columns;
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyList;
use std::collections::HashMap;

/// 页面构建期间保留来源行强引用，防止地址复用；生命周期与 Python 走廊缓存相同。
#[pyclass]
pub(super) struct NativeColumnCache {
    compensated: bool,
    prepared: HashMap<usize, (Py<PyAny>, Vec<(f64, f64)>)>,
    results: HashMap<(u64, Vec<usize>), (usize, f64)>,
    prefixes: HashMap<(u64, usize), (Vec<usize>, Columns)>,
}

#[pymethods]
impl NativeColumnCache {
    /// 当前解释器的求和模式由已核验的 Python 适配层传入。
    #[new]
    fn new(compensated: bool) -> Self {
        Self {
            compensated,
            prepared: HashMap::new(),
            results: HashMap::new(),
            prefixes: HashMap::new(),
        }
    }
    /// 横线起点变化后丢弃累计状态，保留当前构建内的几何锚点和纯几何结果。
    fn clear_prefixes(&mut self) {
        self.prefixes.clear();
    }

    /// 每个来源行只打包一次，严格保持输入顺序、首命中簇与平局优先级。
    fn count(
        &mut self,
        py: Python<'_>,
        rows: &Bound<'_, PyList>,
        height: f64,
        allow_prefix: bool,
    ) -> PyResult<(usize, f64)> {
        if !height.is_finite() {
            return Err(PyValueError::new_err("invalid column height"));
        }
        let mut ids = Vec::with_capacity(rows.len());
        for row in rows.iter() {
            let id = row.as_ptr() as usize;
            if let std::collections::hash_map::Entry::Vacant(entry) = self.prepared.entry(id) {
                let fragments = row.getattr(pyo3::intern!(py, "fragments"))?;
                let fragments = fragments.cast::<PyList>()?;
                let mut anchors = Vec::with_capacity(fragments.len());
                for fragment in fragments.iter() {
                    let bbox = fragment.getattr(pyo3::intern!(py, "local_bbox"))?;
                    let left = bbox.get_item(0)?.extract::<f64>()?;
                    let right = bbox.get_item(2)?.extract::<f64>()?;
                    if !left.is_finite() || !right.is_finite() {
                        return Err(PyValueError::new_err("invalid column coordinates"));
                    }
                    anchors.push((left, right));
                }
                entry.insert((row.unbind(), anchors));
            }
            ids.push(id);
        }
        let bits = if height == 0.0 { 0 } else { height.to_bits() };
        let key = (bits, ids);
        if let Some(result) = self.results.get(&key) {
            return Ok(*result);
        }
        let prefix_key = if allow_prefix {
            key.1.first().map(|first| (bits, *first))
        } else {
            None
        };
        let mut previous = prefix_key.and_then(|key| self.prefixes.remove(&key));
        let reuse = previous
            .as_ref()
            .is_some_and(|(before, _)| before.len() < key.1.len() && key.1.starts_with(before));
        let start = if reuse {
            previous.as_ref().unwrap().0.len()
        } else {
            0
        };
        let mut state = if reuse {
            previous.take().unwrap().1
        } else {
            Columns::new(self.compensated)
        };
        let rows: Vec<_> = key.1[start..]
            .iter()
            .map(|id| self.prepared[id].1.as_slice())
            .collect();
        let result = py
            .detach(|| state.extend_refs(&rows, 3.0_f64.max(height * 0.75)))
            .ok_or_else(|| PyValueError::new_err("invalid column geometry"))?;
        if let Some(prefix_key) = prefix_key {
            self.prefixes.insert(
                prefix_key,
                previous.unwrap_or_else(|| (key.1.clone(), state)),
            );
        }
        self.results.insert(key, result);
        Ok(result)
    }
}
