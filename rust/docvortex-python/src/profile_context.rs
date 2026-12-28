//! 行排版尺度与标题阶段只读快照，保留原行、栏和局部框的身份。
use pyo3::prelude::*;
use pyo3::types::{PyDict, PySet};

/// 单行、短尾和标题缓存共用尺度选择，正文只在行修复后采用 em，规范尺度始终优先使用有效的 em。
#[pyfunction]
pub(super) fn line_style_scale<'py>(
    line: &Bound<'py, PyAny>,
    bbox: &Bound<'py, PyAny>,
    canonical: bool,
) -> PyResult<Bound<'py, PyAny>> {
    let py = line.py();
    let em = line.getattr(pyo3::intern!(py, "em_height"))?;
    let height = if (canonical
        || line
            .getattr(pyo3::intern!(py, "style_scale_repaired"))?
            .is_truthy()?)
        && em.gt(0.0)?
    {
        em
    } else {
        let value = line.getattr(pyo3::intern!(py, "effective_height"))?;
        if value.is_truthy()? {
            value
        } else {
            bbox.get_item(3)?.sub(bbox.get_item(1)?)?
        }
    };
    Ok(if height.gt(0.1)? {
        height
    } else {
        0.1_f64.into_pyobject(py)?.into_any()
    })
}

/// 同一行可以属于多个栏，保留全部归属供语义变更时逐栏失效。
#[pyfunction]
pub(super) fn lane_profile_context_owned<'py>(
    py: Python<'py>,
    lanes: &Bound<'py, PyAny>,
) -> PyResult<(Bound<'py, PyDict>, Bound<'py, PyDict>)> {
    let heights = PyDict::new(py);
    let memberships = PyDict::new(py);
    for lane in lanes.try_iter()? {
        let lane = lane?;
        let lane_id = lane.as_ptr() as usize;
        for row in lane.getattr(pyo3::intern!(py, "lines"))?.try_iter()? {
            let row = row?;
            let line = row.get_item(0)?;
            let bbox = row.get_item(1)?;
            let line_id = line.as_ptr() as usize;
            let key = (line_id, bbox.as_ptr() as usize);
            if !heights.contains(key)? {
                heights.set_item(key, line_style_scale(&line, &bbox, false)?)?;
            }
            if let Some(existing) = memberships.get_item(line_id)? {
                existing.cast::<PySet>()?.add(lane_id)?;
            } else {
                let members = PySet::empty(py)?;
                members.add(lane_id)?;
                memberships.set_item(line_id, members)?;
            }
        }
    }
    Ok((heights, memberships))
}
