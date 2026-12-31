//! PDFium 文档只在创建它的线程上使用和释放。Python 对象持有消息端点，不持有裸指针。
use crate::sdk::{decode, err};
use docvortex::{
    self as dv,
    analyzers::native::{
        PdfModel, PdfPredictOptions, UnicodeErrorLineCandidate, UnicodeErrorLineRepairer,
    },
    pdf::{self, PdfDocument, PdfOptions},
};
use pyo3::{
    exceptions::{PyRuntimeError, PyValueError},
    prelude::*,
};
use serde_json::json;
use std::sync::Arc;
use std::sync::{mpsc, Mutex};
use std::thread;

type Task = Box<dyn FnOnce(&PdfDocument) + Send>;
struct Worker {
    tx: mpsc::Sender<Task>,
    handle: thread::JoinHandle<()>,
}
/// 等待已提交的调用返回，最后在所有者线程上关闭原生文档。
fn stop(worker: Worker) {
    drop(worker.tx);
    let _ = worker.handle.join();
}

#[pyclass(frozen, module = "docvortex._native")]
struct NativePdf {
    owner: u32,
    worker: Mutex<Option<Worker>>,
}
/// PDFium 读取错误保持独立于请求参数错误。
fn pdf_error(error: pdf::PdfError) -> PyErr {
    PyRuntimeError::new_err(error.to_string())
}
/// 给已关闭的文档返回确定的异常。
fn closed() -> PyErr {
    PyValueError::new_err("PDF document is closed")
}

impl Drop for NativePdf {
    /// fork 子进程不持有原始线程，销毁继承的发送端也会尝试唤醒不存在的线程。
    fn drop(&mut self) {
        if self.owner != std::process::id() {
            let inherited = self
                .worker
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .take();
            std::mem::forget(inherited);
        }
    }
}

impl NativePdf {
    /// 任何对继承的锁或通道的操作都必须在进入之前被拒绝。
    fn check_owner(&self) -> PyResult<()> {
        if self.owner == std::process::id() {
            Ok(())
        } else {
            Err(PyRuntimeError::new_err("Inherited PDF document after fork"))
        }
    }

    /// 复制发送端后立即释放锁，避免关闭和在途请求互相阻塞。
    fn call<T: Send + 'static>(
        &self,
        py: Python<'_>,
        f: impl FnOnce(&PdfDocument) -> PyResult<T> + Send + 'static,
    ) -> PyResult<T> {
        self.check_owner()?;
        py.detach(move || {
            let (reply, rx) = mpsc::channel();
            {
                let guard = self.worker.lock().unwrap_or_else(|e| e.into_inner());
                let worker = guard.as_ref().ok_or_else(closed)?;
                worker
                    .tx
                    .send(Box::new(move |doc| {
                        let _ = reply.send(f(doc));
                    }))
                    .map_err(|_| closed())?;
            }
            rx.recv()
                .map_err(|_| PyRuntimeError::new_err("PDF worker exited"))?
        })
    }
}

#[pymethods]
impl NativePdf {
    /// 从已打开的文档读取尺寸，交回原生层规划的窗口和块索引。
    fn visual_plan(&self, py: Python<'_>, model: &str, window: usize) -> PyResult<String> {
        let mut model: Vec<Vec<dv::schema::RawBlock>> = decode(model)?;
        self.call(py, move |doc| {
            let plan = pdf::visuals::plan_visual_pages(doc, &mut model, window).map_err(err)?;
            let r = plan.raster;
            Ok(json!([
                model,
                plan.specs,
                plan.ranges,
                [r.dpi, r.auto_upscale, r.max_upscale_dpi]
            ])
            .to_string())
        })
    }

    /// 新建单文档所有者，在成功打开之前不把未完成的对象暴露给宿主。
    #[new]
    fn new(py: Python<'_>, bytes: &[u8], scale: f64, limit: u32) -> PyResult<Self> {
        crate::check_process()?;
        let data: Arc<[u8]> = Arc::from(bytes);
        py.detach(move || {
            let (tx, rx) = mpsc::channel::<Task>();
            let (ready, initialized) = mpsc::channel();
            let handle = thread::Builder::new()
                .name("docvortex-pdf".into())
                .spawn(move || {
                    let options = PdfOptions {
                        render_scale: scale,
                        render_max_edge: limit,
                    };
                    match PdfDocument::open_with_options(data, options) {
                        Ok(doc) => {
                            if ready.send(Ok(())).is_ok() {
                                for run in rx {
                                    run(&doc)
                                }
                            }
                        }
                        Err(e) => {
                            let _ = ready.send(Err(e.to_string()));
                        }
                    }
                })?;
            initialized
                .recv()
                .map_err(|_| closed())?
                .map_err(PyRuntimeError::new_err)?;
            Ok(Self {
                owner: std::process::id(),
                worker: Mutex::new(Some(Worker { tx, handle })),
            })
        })
    }
    /// 从文档线程取回不含 PDFium 指针的文字层，复用原生字符缓存。
    fn text(
        &self,
        py: Python<'_>,
        index: usize,
        visible: bool,
    ) -> PyResult<crate::text::TextOwner> {
        self.call(py, move |doc| {
            let text = doc
                .page(index)
                .map_err(pdf_error)?
                .get_text_snapshot(visible)
                .map_err(err)?;
            Ok(crate::text::TextOwner::new(text, visible))
        })
    }
    /// 重复关闭安全，释放 GIL 后等待最后一项请求结束。
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        self.check_owner()?;
        let worker = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(worker) = worker {
            py.detach(move || stop(worker));
        }
        Ok(())
    }
    /// 保留惰性读取，页数、尺寸和字符数查询不会触发整页分析。
    #[pyo3(signature=(operation,index=0,visible=false))]
    fn read(
        &self,
        py: Python<'_>,
        operation: String,
        index: usize,
        visible: bool,
    ) -> PyResult<String> {
        self.call(py,move|d|{
            let value=match operation.as_str(){
                "count"=>json!(d.page_count()),
                "metadata"=>json!(d.metadata().map_err(pdf_error)?),
                "size"=>json!(d.page_size(index).map_err(pdf_error)?),
                "rotation"=>json!(d.page_rotation(index).map_err(pdf_error)?),
                "char_count"=>json!(d.page_char_count(index).map_err(pdf_error)?),
                "classify"=>json!(d.classify().map_err(pdf_error)?),
                "text"=>json!(d.get_page_chars_with_geometry(index,visible).map_err(err)?),
                "vectors"=>json!(d.get_page_vector_geometry(index).map_err(err)?),
                "links"=>json!(d.get_page_link_annotations(index).map_err(err)?),
                "images"=>json!(d.get_page_image_infos(index).map_err(err)?),
                "image_boxes"=>json!(d.get_page_image_bboxes(index).map_err(err)?),
                "forms"=>json!(d.get_page_form_bboxes(index).map_err(err)?),
                "signatures"=>json!(d.get_page_signature_bboxes(index).map_err(err)?),
                "snapshot"=>{
                    let s=d.get_page_snapshot(index,visible).map_err(err)?;
                    json!({"size":s.page_size,"rotation":s.rotation,"text":s.text_geometry(),"vectors":s.vector_geometry(),"links":s.link_annotations(),"errors":s.unicode_map_error_indices()})
                },
                _=>return Err(PyValueError::new_err("Unknown PDF query"))
            };
            Ok(value.to_string())
        })
    }
    /// 渲染当前页并返回脱离 PDFium 的 RGB 缓冲区。
    fn page(
        &self,
        py: Python<'_>,
        index: usize,
        scale: Option<f64>,
    ) -> PyResult<(Vec<u8>, [usize; 2], f64)> {
        self.call(py, move |d| {
            let result = d.render_page(index, scale).map_err(err)?;
            Ok((
                result.image.pixels().to_vec(),
                result.image.size(),
                result.scale,
            ))
        })
    }
    /// 保留页面特征驱动的自适应缩放选项。
    fn raster(
        &self,
        py: Python<'_>,
        index: usize,
        opts: (Option<u32>, u32, Option<bool>, Option<u32>),
        render: bool,
    ) -> PyResult<(Vec<u8>, [usize; 2], f64)> {
        self.call(py, move |d| {
            let page = d.page(index).map_err(pdf_error)?;
            let opts = raster_options(opts);
            if !render {
                return Ok((
                    vec![],
                    [0, 0],
                    pdf::raster::resolve_page_render_scale(&page, opts),
                ));
            }
            let result = pdf::raster::page_to_image(&page, opts).map_err(err)?;
            Ok((
                result.image.pixels().to_vec(),
                result.image.size(),
                result.scale,
            ))
        })
    }
    /// 对整页和归一化区域直接编码，避免向宿主复制整页像素。
    #[pyo3(signature=(index,bbox,fmt,scale))]
    fn image(
        &self,
        py: Python<'_>,
        index: usize,
        bbox: Option<[f64; 4]>,
        fmt: String,
        scale: Option<f64>,
    ) -> PyResult<(Vec<u8>, u32, u32)> {
        self.call(py, move |d| {
            let a = d
                .render_image(index, bbox, fmt.parse().map_err(err)?, scale)
                .map_err(err)?;
            Ok((a.data, a.width, a.height))
        })
    }
    /// 以 PDF 点坐标裁图，使用 SDK 原生默认编码。
    fn crop(&self, py: Python<'_>, index: usize, bbox: [f64; 4]) -> PyResult<Vec<u8>> {
        self.call(py, move |d| d.crop_image(bbox, index).map_err(err))
    }
}

/// 归一化 Python 暴露的渲染参数元组。
pub fn raster_options(
    (dpi, max_width_or_height, auto_upscale, max_upscale_dpi): (
        Option<u32>,
        u32,
        Option<bool>,
        Option<u32>,
    ),
) -> pdf::raster::RasterOptions {
    pdf::raster::RasterOptions {
        dpi,
        max_width_or_height,
        auto_upscale,
        max_upscale_dpi,
    }
}

/// 使用同一计算入口预估页面像素与缩放比例。
#[pyfunction]
fn render_estimate(
    size: [f64; 2],
    opts: (Option<u32>, u32, Option<bool>, Option<u32>),
    bitmap: Option<f64>,
) -> (f64, u64) {
    let opts = raster_options(opts);
    (
        pdf::raster::compute_render_scale(size, opts, bitmap),
        pdf::raster::estimate_page_image_bytes(size, opts),
    )
}

/// 组装原始字符记录的行，保持自定义上标及行距阈值。
#[pyfunction]
fn group_lines(py: Python<'_>, data: &str, sup: f64, distance: f64) -> PyResult<String> {
    let chars: Vec<pdf::Char> = decode(data)?;
    let lines = py
        .detach(|| pdf::get_lines_from_chars(&chars, sup, distance))
        .map_err(err)?;
    Ok(json!(lines).to_string())
}

/// 仅处理单页图像转换，长图选项由分页入口提供。
#[pyfunction]
fn image_pdf(py: Python<'_>, bytes: &[u8], scale: f64, limit: u32) -> PyResult<Vec<u8>> {
    py.detach(|| {
        PdfDocument::from_image_with_options(
            bytes,
            PdfOptions {
                render_scale: scale,
                render_max_edge: limit,
            },
            None,
        )
        .map(|doc| doc.bytes().to_vec())
    })
    .map_err(err)
}

/// 暴露实际加载的 PDFium 及字体提供器信息。
#[pyfunction]
fn runtime_info(py: Python<'_>) -> PyResult<String> {
    let i = py
        .detach(pdf::initialize_pdfium_runtime)
        .map_err(pdf_error)?;
    Ok(json!({"pdfium_version":i.pdfium_version,"font_policy":i.font_policy,"font_name":i.font_name,"font_sha256":i.font_sha256,"bundled_requests":i.bundled_requests,"full_font_copies":i.full_font_copies}).to_string())
}

/// 模型在调用线程持有独立文档，使用户修复回调可安全查询原页面。
#[pyfunction]
fn pdf_model(
    py: Python<'_>,
    data: &[u8],
    structure: &str,
    collect: bool,
    callback: Option<Py<PyAny>>,
) -> PyResult<String> {
    py.detach(move||{
        let doc=PdfDocument::open(data).map_err(pdf_error)?;
        let mut model=PdfModel::default();
        let mut failure=None;
        let mut repair=|lines:&[UnicodeErrorLineCandidate]|{
            Python::attach(|py|callback.as_ref().expect("repair callback").bind(py).call1((json!(lines).to_string(),))?.extract()).map_err(|e:PyErr|{
                failure=Some(e);
                dv::schema::invalid("Unicode repair callback failed")
            })
        };
        let opts=PdfPredictOptions{pdf_structure:structure,collect_layout_diagnostics:collect,unicode_error_line_repairer:callback.as_ref().map(|_|&mut repair as &mut UnicodeErrorLineRepairer<'_>)};
        let pages=model.predict(&doc,opts);
        if let Some(e)=failure{return Err(e)}
        Ok(json!({"pages":pages.map_err(err)?,"extensions":model.extensions,"diagnostics":model.diagnostics,"confidences":model.layout_page_confidences,"assessments":model.layout_page_assessments}).to_string())
    })
}

/// 注册页面访问和模型预测，不把底层动态库地址交给解释器。
pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<NativePdf>()?;
    macro_rules! add {($($name:ident),*)=>{$(m.add_function(wrap_pyfunction!($name,m)?)?;)*}}
    add!(
        group_lines,
        image_pdf,
        runtime_info,
        pdf_model,
        render_estimate
    );
    Ok(())
}
