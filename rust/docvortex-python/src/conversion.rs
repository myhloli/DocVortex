//! 绑定模块共用的框读取与 Python 四元组转换，不承载计算决策。

use docvortex_core::geometry::Box4;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyTuple};

/// 持有 GIL 和字典强引用时只读借用键指针，保留完整类型校验且不逐键增减引用。
pub(super) fn plain_string_keys(value: &Bound<'_, PyDict>) -> bool {
    let mut position = 0;
    let mut key = std::ptr::null_mut();
    // 安全：调用方提供普通字典，循环内没有 Python 回调或 GIL 释放，字典不会被修改。
    unsafe {
        while pyo3::ffi::PyDict_Next(
            value.as_ptr(),
            &mut position,
            &mut key,
            std::ptr::null_mut(),
        ) != 0
        {
            if pyo3::ffi::PyUnicode_CheckExact(key) == 0 {
                return false;
            }
        }
    }
    true
}

pub(super) type BoxTuple = (f64, f64, f64, f64);

/// 在 Python 绑定层将框数组物化为原有不可变四元组。
pub(super) fn box_tuple(b: Box4) -> BoxTuple {
    (b[0], b[1], b[2], b[3])
}

/// 直接读取原生 Bbox 或四元坐标，缺失和不完整的框不提供几何证据。
pub(super) fn read_box(value: &Bound<'_, PyAny>) -> Option<Box4> {
    if value.is_none() {
        return None;
    }
    if value.is_instance_of::<PyList>() || value.is_instance_of::<PyTuple>() {
        return value.extract().ok();
    }
    value
        .getattr(pyo3::intern!(value.py(), "bbox"))
        .ok()?
        .extract()
        .ok()
}

/// 批量读取当前字符框，不再把失败项回送 Python 重试。
pub(super) fn read_boxes(values: &Bound<'_, PyList>) -> Vec<Option<Box4>> {
    values.iter().map(|value| read_box(&value)).collect()
}
