//! 页码和坐标的类型适配。所有取整、边界处理与数值算法均由 SDK 执行。
use crate::sdk::err;
use docvortex::{
    geometry as g, page_range as r,
    schema::{BBox, IntBBox},
};
use pyo3::prelude::*;

/// 使用同一坐标空间实现转换。
#[pyfunction]
#[pyo3(signature=(bbox,src,dst,size,scale,clip))]
fn convert_bbox(
    bbox: Option<BBox>,
    src: &str,
    dst: &str,
    size: [f64; 2],
    scale: f64,
    clip: bool,
) -> PyResult<Option<BBox>> {
    Ok(g::convert_bbox(
        bbox,
        src.parse().map_err(err)?,
        dst.parse().map_err(err)?,
        size,
        scale,
        clip,
    ))
}

/// 保留点阵和扁平矩形两种输入的不同含义。
#[pyfunction]
#[pyo3(signature=(values,points,size))]
fn int_bbox(values: &[u8], points: bool, size: Option<[usize; 2]>) -> PyResult<Option<IntBBox>> {
    if !values.len().is_multiple_of(8) || (points && !values.len().is_multiple_of(16)) {
        return Err(pyo3::exceptions::PyValueError::new_err(
            "Invalid coordinates",
        ));
    }
    if points {
        let v = bytemuck::pod_collect_to_vec::<u8, [f64; 2]>(values);
        g::normalize_to_int_bbox(g::BoxInput::Points(&v), size).map_err(err)
    } else {
        let v = bytemuck::pod_collect_to_vec::<u8, f64>(values);
        g::normalize_to_int_bbox(g::BoxInput::Flat(&v), size).map_err(err)
    }
}

/// 为单纯转发的原语保留独立的 Python 名称，统一转换 SDK 错误。
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    macro_rules! expose {
        ($name:ident($($k:ident:$ty:ty),*) -> $out:ty, $body:expr) => {{
            /// 类型转换后直接委托对应的 Rust 函数。
            #[pyfunction]
            #[pyo3(signature=($($k),*))]
            fn $name($($k:$ty),*) -> $out { $body }
            m.add_function(wrap_pyfunction!($name,m)?)?;
        }};
    }
    m.add_function(wrap_pyfunction!(convert_bbox, m)?)?;
    m.add_function(wrap_pyfunction!(int_bbox, m)?)?;
    expose!(
        get_end_page_id(end: Option<i64>, count: usize) -> i64,
        r::get_end_page_id(end, count)
    );
    expose!(
        normalize_page_range_input(raw: &str) -> PyResult<String>,
        r::normalize_page_range_input(raw).map_err(err)
    );
    expose!(
        parse_page_range(raw: &str, count: usize) -> PyResult<Vec<usize>>,
        r::parse_page_range(raw, count).map_err(err)
    );
    expose!(
        expand_page_range(raw: &str, count: usize) -> PyResult<String>,
        r::expand_page_range(raw, count).map_err(err)
    );
    expose!(
        normalize_result_page_range(raw: &str) -> PyResult<String>,
        r::normalize_result_page_range(raw).map_err(err)
    );
    expose!(
        parse_page_range_set(raw: &str) -> PyResult<std::collections::HashSet<usize>>,
        r::parse_page_range_set(raw).map_err(err)
    );
    expose!(
        count_pages_in_range(raw: &str) -> PyResult<usize>,
        r::count_pages_in_range(raw).map_err(err)
    );
    expose!(
        format_page_range(pages: Vec<usize>) -> String,
        r::format_page_range(pages)
    );
    expose!(bbox_center(a: BBox) -> [f64; 2], g::bbox_center(a));
    expose!(bbox_to_quad(a: BBox) -> [[f32; 2]; 4], g::bbox_to_quad(a));
    expose!(
        bbox_distance(a: BBox, b: BBox) -> f64,
        g::bbox_distance(a, b)
    );
    expose!(
        bbox_center_distance(a: BBox, b: BBox) -> f64,
        g::bbox_center_distance(a, b)
    );
    expose!(
        bbox_relative_pos(a: BBox, b: BBox) -> (bool, bool, bool, bool),
        g::bbox_relative_pos(a, b)
    );
    expose!(
        calculate_overlap_area_2_minbox_area_ratio(a: BBox, b: BBox) -> f64,
        g::calculate_overlap_area_2_minbox_area_ratio(a, b)
    );
    expose!(
        calculate_overlap_area_in_bbox1_area_ratio(a: BBox, b: BBox) -> f64,
        g::calculate_overlap_area_in_bbox1_area_ratio(a, b)
    );
    expose!(
        normalize_bbox(a: BBox) -> Option<BBox>,
        g::normalize_bbox(Some(a))
    );
    expose!(
        rotate_bbox(a: BBox, w: f64, h: f64, angle: i32) -> BBox,
        g::rotate_bbox(a, w, h, angle)
    );
    expose!(
        normalize_quarter_turn_angle(angle: f64) -> i32,
        g::normalize_quarter_turn_angle(angle)
    );
    Ok(())
}
