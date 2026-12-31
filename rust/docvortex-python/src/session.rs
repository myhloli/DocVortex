//! 页面渲染会话与低层辅助操作。阻塞的工作进程调用不持有 GIL。
use crate::sdk::err;
use docvortex::pdf::{
    self,
    images::{ImageType, PageImageData, RenderedPage},
    raster, session, RenderRequest, SessionOptions,
};
use docvortex_core::geometry as g;
use pyo3::{exceptions::PyValueError, prelude::*};
use std::time::Duration;
type Raster = (Option<u32>, u32, Option<bool>, Option<u32>);
type Page = (f64, Option<(Vec<u8>, [usize; 2])>, Option<String>);

/// 保留比例，内存像素和 JPEG 字符串互斥。
fn result(page: RenderedPage) -> Page {
    match page.data {
        PageImageData::Base64(s) => (page.scale, None, Some(s)),
        PageImageData::Pixels(a) => (page.scale, Some((a.pixels().to_vec(), a.size())), None),
    }
}

/// 只接受原有的两种图像输出枚举。
fn kind(s: &str) -> PyResult<ImageType> {
    match s {
        "pil_img" => Ok(ImageType::Pixels),
        "base64_img" => Ok(ImageType::Base64),
        _ => Err(PyValueError::new_err("Unsupported image type")),
    }
}

/// 将宿主秒数转换为单调时钟期限。
pub fn timeout(t: Option<f64>) -> PyResult<Option<Duration>> {
    t.map(|value| {
        Duration::try_from_secs_f64(value)
            .map_err(|_| PyValueError::new_err("timeout must be positive"))
    })
    .transpose()
}

#[pyclass(frozen, module = "docvortex._native")]
pub struct NativeSession {
    inner: Option<pdf::PdfRenderSession>,
    owner: u32,
}
impl NativeSession {
    /// 禁止子进程等待或取消父进程的工作进程。
    pub fn get(&self) -> PyResult<&pdf::PdfRenderSession> {
        if self.owner != std::process::id() {
            return Err(pyo3::exceptions::PyRuntimeError::new_err(
                "Inherited PDF session after fork",
            ));
        }
        Ok(self.inner.as_ref().expect("live render session"))
    }
}
impl Drop for NativeSession {
    /// 继承的租约只允许创建进程释放，子进程退出时由系统回收副本。
    fn drop(&mut self) {
        if self.owner != std::process::id() {
            std::mem::forget(self.inner.take());
        }
    }
}

#[pymethods]
impl NativeSession {
    /// 保存独立副本，SDK 按需创建工作进程和共享缓存。
    #[new]
    #[pyo3(signature=(data,threads,seconds))]
    fn new(
        py: Python<'_>,
        data: &[u8],
        threads: Option<usize>,
        seconds: Option<f64>,
    ) -> PyResult<Self> {
        crate::check_process()?;
        let options = SessionOptions {
            threads,
            timeout: timeout(seconds)?,
        };
        py.detach(|| pdf::PdfRenderSession::new(data, options))
            .map(|s| Self {
                inner: Some(s),
                owner: std::process::id(),
            })
            .map_err(err)
    }
    /// 批量渲染连续页面，异常和取消由会话统一处理。
    #[pyo3(signature=(start,end,raster,format,seconds))]
    fn render(
        &self,
        py: Python<'_>,
        start: usize,
        end: usize,
        raster: Raster,
        format: &str,
        seconds: Option<f64>,
    ) -> PyResult<Vec<Page>> {
        let req = RenderRequest {
            start_page_id: start,
            end_page_id: end,
            raster: crate::pdf::raster_options(raster),
            image_type: kind(format)?,
            timeout: timeout(seconds)?,
        };
        let session = self.get()?;
        py.detach(|| session.render(req))
            .map(|v| v.into_iter().map(result).collect())
            .map_err(err)
    }
    /// 仅传递区域记录，让渲染工作进程直接输出已编码裁片。
    #[pyo3(signature=(start,end,raster,seconds,crops))]
    fn crops(
        &self,
        py: Python<'_>,
        start: usize,
        end: usize,
        raster: Raster,
        seconds: Option<f64>,
        crops: &str,
    ) -> PyResult<Vec<Vec<(usize, String)>>> {
        let specs: Vec<Vec<pdf::visuals::CropSpec>> = crate::sdk::decode(crops)?;
        let req = RenderRequest {
            start_page_id: start,
            end_page_id: end,
            raster: crate::pdf::raster_options(raster),
            timeout: timeout(seconds)?,
            ..Default::default()
        };
        let session = self.get()?;
        py.detach(|| session.render_crops(req, &specs)).map_err(err)
    }
    /// 取消本会话任务并等待文件句柄关闭，其他文档仍可继续。
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        let session = self.get()?;
        py.detach(|| session.close());
        Ok(())
    }
    /// 使用原生源缓冲确认文档身份，关闭后也不会额外保存输入。
    fn validate(&self, data: &[u8]) -> PyResult<()> {
        self.get()?.validate_input(data).map_err(err)
    }
    /// 返回 SDK 最终采用的并发和超时时间。
    fn settings(&self) -> PyResult<(usize, f64)> {
        let session = self.get()?;
        Ok((session.threads, session.timeout.as_secs_f64()))
    }
    /// 从同一个原生事件记录恢复工作进程的诊断数据。
    fn diagnostics(&self, closed: bool) -> PyResult<String> {
        use serde_json::json;
        let session = self.get()?;
        let values: Vec<_> = if closed {
            session.close_diagnostics().into_iter().map(|d|json!({"pid":d.pid,"input_released":d.input_released,"worker_terminated":d.worker_terminated})).collect()
        } else {
            session.worker_diagnostics().into_iter().map(|d|json!({"pid":d.pid,"document_opens":d.document_opens,"page_count":d.page_count})).collect()
        };
        Ok(json!(values).to_string())
    }
}

/// 无显式会话时交给 SDK 根据后端设置分配进程或单次租约。
#[pyfunction]
#[pyo3(signature=(data,start,end,raster,format,settings))]
fn load_pdf_range(
    py: Python<'_>,
    data: &[u8],
    start: usize,
    end: usize,
    raster: Raster,
    format: &str,
    settings: (Option<usize>, Option<f64>),
) -> PyResult<Vec<Page>> {
    crate::check_process()?;
    let options = SessionOptions {
        threads: settings.0,
        timeout: timeout(settings.1)?,
    };
    let req = RenderRequest {
        start_page_id: start,
        end_page_id: end,
        raster: crate::pdf::raster_options(raster),
        image_type: kind(format)?,
        timeout: options.timeout,
    };
    py.detach(|| session::load_images_from_pdf_bytes_range(data, req, options, None))
        .map(|v| v.into_iter().map(result).collect())
        .map_err(err)
}

/// 未传会话时，按 SDK 选定的后端执行一次裁图。
#[pyfunction]
#[pyo3(signature=(data,start,end,raster,crops,settings))]
fn load_pdf_crops(
    py: Python<'_>,
    data: &[u8],
    start: usize,
    end: usize,
    raster: Raster,
    crops: &str,
    settings: (Option<usize>, Option<f64>),
) -> PyResult<Vec<Vec<pdf::visuals::CropResult>>> {
    crate::check_process()?;
    let specs: Vec<Vec<pdf::visuals::CropSpec>> = crate::sdk::decode(crops)?;
    let options = SessionOptions {
        threads: settings.0,
        timeout: timeout(settings.1)?,
    };
    let request = RenderRequest {
        start_page_id: start,
        end_page_id: end,
        raster: crate::pdf::raster_options(raster),
        timeout: options.timeout,
        ..Default::default()
    };
    py.detach(|| pdf::visuals::load_visual_crops(data, request, options, &specs))
        .map_err(err)
}

/// 原调用者可显式使用当前进程逐页渲染。
#[pyfunction]
#[pyo3(signature=(data,start,end,raster,format))]
fn load_pdf_core(
    py: Python<'_>,
    data: &[u8],
    start: usize,
    end: Option<usize>,
    raster: Raster,
    format: &str,
) -> PyResult<Vec<Page>> {
    let kind = kind(format)?;
    py.detach(|| {
        session::load_images_from_pdf_core(
            data,
            start,
            end,
            crate::pdf::raster_options(raster),
            kind,
        )
    })
    .map(|v| v.into_iter().map(result).collect())
    .map_err(err)
}

type RewriteResult = (Vec<u8>, Option<Vec<usize>>, Vec<usize>, bool);

/// 页面重写只返回实际保留页和损坏页索引。
#[pyfunction]
#[pyo3(signature=(data,start,end,indices))]
fn rewrite_pdf(
    py: Python<'_>,
    data: &[u8],
    start: i64,
    end: Option<i64>,
    indices: Option<Vec<i64>>,
) -> PyResult<RewriteResult> {
    let v = py
        .detach(|| {
            pdf::safe_rewrite_pdf_bytes_with_pdfium_result(data, start, end, indices.as_deref())
        })
        .map_err(|e| PyValueError::new_err(e.to_string()))?;
    Ok((
        v.pdf_bytes,
        v.retained_page_indices,
        v.broken_page_indices,
        v.used_original,
    ))
}

/// 关闭兼容渲染池。解释器正常退出时也收回独立会话所用的工作进程。
#[pyfunction]
fn shutdown_pdf(py: Python<'_>, sessions: bool) -> PyResult<()> {
    crate::check_process()?;
    py.detach(|| {
        session::shutdown_pdf_render_executor();
        if sessions {
            session::shutdown_pdf_render_sessions();
        }
    });
    Ok(())
}
/// 注册文档会话及原有字符框依赖的几何接口。
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<NativeSession>()?;
    m.add_function(wrap_pyfunction!(load_pdf_core, m)?)?;
    m.add_function(wrap_pyfunction!(load_pdf_crops, m)?)?;
    m.add_function(wrap_pyfunction!(load_pdf_range, m)?)?;
    m.add_function(wrap_pyfunction!(rewrite_pdf, m)?)?;
    m.add_function(wrap_pyfunction!(shutdown_pdf, m)?)?;
    macro_rules! expose {
        ($name:ident($($k:ident:$ty:ty),*) -> $out:ty, $body:expr) => {{
            /// 将 PDF 公开操作转发给同名的 SDK 入口。
            #[pyfunction]
            fn $name($($k:$ty),*) -> $out { $body }
            m.add_function(wrap_pyfunction!($name,m)?)?;
        }};
    }
    use g::{Box4, Size};
    expose!(box_center(b: Box4) -> Size, g::center(b));
    expose!(
        box_bounds(pair: [Box4; 2], intersect: bool) -> Box4,
        g::bounds(pair[0], pair[1], intersect)
    );
    expose!(
        box_axis_overlap(a: Box4, b: Box4, v: bool, r: bool) -> f64,
        g::axis_overlap(a, b, v as usize, r)
    );
    expose!(
        box_overlap(a: Box4, b: Box4, smaller: bool) -> f64,
        g::overlap(a, b, smaller)
    );
    expose!(
        box_intersection_area(a: Box4, b: Box4) -> f64,
        g::area(g::intersection(a, b))
    );
    expose!(
        rotate_character_box(a: Box4, size: Size, angle: i32) -> Box4,
        g::ordered(g::rotate(a, size, 360 - angle.rem_euclid(360)))
    );
    expose!(get_default_pdf_render_dpi()->u32,raster::get_default_pdf_render_dpi());
    expose!(get_pdf_auto_upscale()->bool,raster::get_pdf_auto_upscale());
    expose!(get_pdf_max_upscale_dpi()->u32,raster::get_pdf_max_upscale_dpi());
    expose!(get_pdf_render_backend()->PyResult<String>,session::get_pdf_render_backend().map(|v|format!("{v:?}").to_lowercase()).map_err(err));
    expose!(
        clamp_render_scale_to_max_edge(scale: f64, side: f64, max: u32) -> f64,
        raster::clamp_render_scale_to_max_edge(scale, side, max)
    );
    Ok(())
}
