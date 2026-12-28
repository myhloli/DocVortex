//! 上下标分类与配对绑定，Python 继续负责文本解释与物化。

use docvortex_core::geometry::Size;
use pyo3::prelude::*;
use pyo3::types::PyList;

use super::conversion::read_boxes;

/// 批量计算行内上下标双向最近配对，Python 继续负责递归物化。
#[pyfunction]
pub(super) fn inline_script_matches(
    py: Python<'_>,
    records: Vec<docvortex_core::inline_pairs::Record>,
) -> Option<Vec<(usize, usize, bool, bool)>> {
    py.detach(|| docvortex_core::inline_pairs::matches(records))
}

/// 为 token 业务精炼返回已确认的数字引用位置，角色和字符数量不一致时显式失败。
#[pyfunction]
pub(super) fn numeric_script_indices(
    py: Python<'_>,
    records: Vec<docvortex_core::scripts::Record>,
    roles: Vec<u8>,
) -> PyResult<Vec<usize>> {
    if records.len() != roles.len() {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "script role count differs",
        ));
    }
    Ok(py.detach(move || docvortex_core::scripts::numeric_indices(records, &roles)))
}

/// 将独立公式分段的列式输入一次交给 Rust；每段保持原来的分类边界。
#[pyfunction]
pub(super) fn script_roles_raw_batch(
    py: Python<'_>,
    loose: &Bound<'_, PyList>,
    tight: &Bound<'_, PyList>,
    origins: Vec<Option<Size>>,
    flags: Vec<u32>,
    fonts: Vec<i64>,
    offsets: Vec<usize>,
) -> PyResult<Vec<Option<Vec<u8>>>> {
    let loose = read_boxes(loose);
    let tight = read_boxes(tight);
    let count = loose.len();
    if [tight.len(), origins.len(), flags.len(), fonts.len()]
        .iter()
        .any(|n| *n != count)
        || offsets.first() != Some(&0)
        || offsets.last() != Some(&count)
        || offsets.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "script batch lengths or offsets differ",
        ));
    }
    Ok(py.detach(move || {
        let records: Vec<_> = loose
            .into_iter()
            .zip(tight)
            .zip(origins)
            .zip(flags)
            .zip(fonts)
            .map(|((((l, t), o), flag), font)| docvortex_core::scripts::record(l, t, o, flag, font))
            .collect();
        offsets
            .windows(2)
            .map(|pair| docvortex_core::scripts::classify(records[pair[0]..pair[1]].to_vec()))
            .collect()
    }))
}
