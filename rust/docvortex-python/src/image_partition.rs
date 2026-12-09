//! 长图规划的薄绑定，借用连续 RGB 缓冲区并验证参数，不返回全幅分析数组。

use pyo3::{
    buffer::PyBuffer,
    exceptions::{PyMemoryError, PyValueError},
    prelude::*,
    types::{PyBytes, PyMemoryView},
};

/// 沿 memoryview 和 NumPy 的所有者找到不可变字节；仅在地址范围也吻合时才借用。
fn immutable_owner<'py>(data: &Bound<'py, PyAny>) -> Option<Bound<'py, PyBytes>> {
    let mut owner = data.clone();
    for _ in 0..4 {
        if let Ok(bytes) = owner.cast::<PyBytes>() {
            return Some(bytes.clone());
        }
        owner = if owner.is_instance_of::<PyMemoryView>() {
            owner.getattr("obj").ok()?
        } else {
            owner.getattr("base").ok()?
        };
    }
    None
}

/// 接受连续无符号字节缓冲区。借用不可变字节或复制其他缓冲区后，释放 GIL 进行规划。
#[pyfunction]
#[pyo3(signature = (data, width, height, target_ratio, max_analysis_pixels, max_candidates, max_search_edges, max_pages, protected_ranges=None, max_page_height=None, stage_guards=None))]
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
pub fn image_partition_plan(
    py: Python<'_>,
    data: &Bound<'_, PyAny>,
    width: usize,
    height: usize,
    target_ratio: f64,
    max_analysis_pixels: usize,
    max_candidates: usize,
    max_search_edges: usize,
    max_pages: usize,
    protected_ranges: Option<Vec<[usize; 2]>>,
    max_page_height: Option<usize>,
    stage_guards: Option<(Vec<[usize; 2]>, Vec<[usize; 2]>)>,
) -> PyResult<(
    Vec<usize>,
    Vec<[usize; 2]>,
    Vec<[usize; 2]>,
    [usize; 6],
    Vec<[usize; 2]>,
    Vec<[usize; 2]>,
)> {
    let buffer = PyBuffer::<u8>::get(data)?;
    if buffer.dimensions() == 0
        || !buffer.is_c_contiguous()
        || buffer.item_size() != 1
        || buffer.format().to_bytes() != b"B"
        || width.checked_mul(height).and_then(|n| n.checked_mul(3)) != Some(buffer.len_bytes())
        || buffer.len_bytes() == 0
    {
        return Err(PyValueError::new_err(
            "expected C-contiguous uint8 RGB buffer matching image dimensions",
        ));
    }
    let (primary, tight) = stage_guards.unwrap_or_default();
    let run = |input: &[u8]| {
        docvortex_core::image_partition::plan_rgb_with_guards(
            input,
            width,
            height,
            target_ratio,
            max_analysis_pixels,
            max_candidates,
            max_search_edges,
            max_pages,
            protected_ranges.as_deref().unwrap_or(&[]),
            max_page_height,
            (&primary, &tight),
        )
    };
    let owner = buffer.readonly().then(|| immutable_owner(data)).flatten();
    let immutable = owner.as_ref().and_then(|bytes| {
        let bytes = bytes.as_bytes();
        let offset = (buffer.buf_ptr() as usize).checked_sub(bytes.as_ptr() as usize)?;
        bytes.get(offset..offset.checked_add(buffer.len_bytes())?)
    });
    let plan = if let Some(input) = immutable {
        py.detach(|| run(input))
    } else {
        let mut owned = vec![0; buffer.len_bytes()];
        buffer.copy_to_slice(py, &mut owned)?;
        py.detach(|| run(&owned))
    }
    .map_err(|error| {
        if error.starts_with("resource_limit:") {
            PyMemoryError::new_err(error)
        } else {
            PyValueError::new_err(error)
        }
    })?;
    Ok((
        plan.cuts,
        plan.tall_regions,
        plan.short_regions,
        [
            plan.analysis_size[0],
            plan.analysis_size[1],
            plan.component_count,
            plan.candidate_count,
            plan.rejected_count,
            plan.evaluated_edges,
        ],
        plan.table_boundaries,
        plan.soft_boundaries,
    ))
}

/// 在释放 GIL 后恢复整批 PNG 扫描行，交还像素和下一批解码所需的行状态。
#[pyfunction]
#[pyo3(signature = (scanlines, prev_row, width, color_type, palette=None, trns=None))]
pub fn png_unfilter_to_rgb<'py>(
    py: Python<'py>,
    scanlines: &[u8],
    prev_row: &[u8],
    width: usize,
    color_type: u8,
    palette: Option<&[u8]>,
    trns: Option<&[u8]>,
) -> PyResult<(Bound<'py, PyBytes>, Bound<'py, PyBytes>)> {
    let (rgb, last) = py
        .detach(|| {
            docvortex_core::png_stream::unfilter_to_rgb(
                scanlines, prev_row, width, color_type, palette, trns,
            )
        })
        .map_err(PyValueError::new_err)?;
    Ok((PyBytes::new(py, &rgb), PyBytes::new(py, &last)))
}
