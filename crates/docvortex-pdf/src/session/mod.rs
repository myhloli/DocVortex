//! 有界隔离渲染池。会话串行处理同一文档的窗口，窗口之间出让进程预算。
use super::*;
use crate::images::{ImageType, RenderedPage};
use crate::visuals::{CropResult, CropSpec};
use docvortex_schema::RawBlock;
use parking_lot::{Condvar, Mutex};
use std::{
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};
mod pool;
mod protocol;
use pool::*;
pub use pool::{shutdown_pdf_render_executor, shutdown_pdf_render_sessions};
pub use protocol::serve_worker;
use protocol::{Output, Request};
pub const MAX_PDF_RENDER_PROCESSES: usize = 3;
pub const MIN_PAGES_PER_RENDER_PROCESS: usize = 30;
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum RenderBackend {
    Session,
    Legacy,
}
/// auto 与 session 共享文档级缓存，旧入口保留连续分片和按任务开关文档的语义。
pub fn get_pdf_render_backend() -> Result<RenderBackend> {
    match std::env::var("DOCVORTEX_PDF_RENDER_BACKEND")
        .unwrap_or_else(|_| "auto".into())
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "auto" | "session" => Ok(RenderBackend::Session),
        "legacy" => Ok(RenderBackend::Legacy),
        _ => Err(invalid(
            "DOCVORTEX_PDF_RENDER_BACKEND must be auto, legacy or session",
        )),
    }
}
/// 默认限制包含排队、打开和读取所有页面耗时。
pub fn get_load_images_timeout() -> u32 {
    raster::positive_env("DOCVORTEX_PDF_RENDER_TIMEOUT", 300)
}
/// 默认子进程额度同时受进程和 CPU 总量约束。
pub fn get_load_images_threads() -> usize {
    raster::positive_env("DOCVORTEX_PDF_RENDER_THREADS", 3) as usize
}
/// 始终至少允许一个工作进程，保持总量与原渲染后端一致。
fn max_workers() -> usize {
    thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_PDF_RENDER_PROCESSES)
}
/// 旧式批量入口按连续页平均分配，余数从首段开始分发。
pub fn render_process_plan(start: usize, end: usize, threads: usize) -> Vec<(usize, usize)> {
    if end < start {
        return vec![];
    }
    let pages = (end - start).saturating_add(1);
    let count = (pages / MIN_PAGES_PER_RENDER_PROCESS)
        .max(1)
        .min(threads.clamp(1, max_workers()));
    let mut next = start;
    (0..count)
        .map(|i| {
            let n = pages / count + usize::from(i < pages % count);
            let first = next;
            next = first.saturating_add(n);
            (first, first + n.saturating_sub(1))
        })
        .collect()
}
#[derive(Debug, Default, Clone, Copy)]
pub struct SessionOptions {
    pub threads: Option<usize>,
    pub timeout: Option<Duration>,
}
#[derive(Debug, Default, Clone, Copy)]
pub struct RenderRequest {
    pub start_page_id: usize,
    pub end_page_id: usize,
    pub raster: RasterOptions,
    pub image_type: ImageType,
    pub timeout: Option<Duration>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkerDiagnostic {
    pub pid: u32,
    pub document_opens: usize,
    pub page_count: usize,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloseDiagnostic {
    pub pid: u32,
    pub input_released: bool,
    pub worker_terminated: bool,
}
#[derive(Default)]
struct Events {
    opens: Mutex<Vec<WorkerDiagnostic>>,
    closes: Mutex<Vec<CloseDiagnostic>>,
}
pub struct PdfRenderSession {
    task: Mutex<()>,
    source: Mutex<Option<Arc<[u8]>>>,
    events: Arc<Events>,
    cancelled: AtomicBool,
    pub timeout: Duration,
    pub threads: usize,
    mode: RenderBackend,
}
/// 区分协议与工作进程失败、任务取消、超时及调用参数错误。
fn worker_error(s: impl Into<String>) -> DocumentError {
    DocumentError::new("pdf_render_worker", s, None)
}
/// 将各处超时统一为 SDK 可识别的错误码。
fn timeout(s: impl Into<String>) -> DocumentError {
    DocumentError::new("timeout", s, None)
}
/// 正在进行的操作收到显式取消时不再提交后续窗口。
fn cancelled() -> DocumentError {
    DocumentError::new("cancelled", "PDF render session cancelled", None)
}
/// 裁片按请求中的页偏移取值。模型引用只在本次宿主调用内有效。
#[derive(Clone, Copy)]
struct CropBatch<'a> {
    specs: &'a [Vec<CropSpec>],
    original: Option<&'a [Vec<RawBlock>]>,
}

impl PdfRenderSession {
    /// 保存只读输入，直到首个实际窗口才租用进程。调用方可以将会话放入 Arc 在不同线程取消。
    pub fn new(data: impl Into<Arc<[u8]>>, options: SessionOptions) -> Result<Self> {
        let data = data.into();
        if data.is_empty() {
            return Err(invalid("PDF input must not be empty"));
        }
        let timeout = options
            .timeout
            .unwrap_or_else(|| Duration::from_secs(get_load_images_timeout().into()));
        if timeout.is_zero() {
            return Err(invalid("timeout must be positive"));
        }
        let threads = options
            .threads
            .filter(|&t| t != 0)
            .unwrap_or_else(get_load_images_threads)
            .clamp(1, max_workers());
        Ok(Self {
            task: Mutex::new(()),
            source: Mutex::new(Some(data)),
            events: Arc::default(),
            cancelled: AtomicBool::new(false),
            threads,
            timeout,
            mode: RenderBackend::Session,
        })
    }
    /// 会话的文档身份按字节核实，同值的外部缓冲亦可复用。
    pub fn validate_input(&self, data: &[u8]) -> Result<()> {
        let source = self.source.lock();
        if source
            .as_deref()
            .is_some_and(|v| std::ptr::eq(v, data) || v == data)
        {
            Ok(())
        } else {
            Err(invalid("PDF render session input does not match"))
        }
    }
    /// 返回每次真正打开文档的进程和页数，复用已有句柄不重复计数。
    pub fn worker_diagnostics(&self) -> Vec<WorkerDiagnostic> {
        self.events.opens.lock().clone()
    }
    /// 返回显式关闭及故障强制终止的输入回收记录。
    pub fn close_diagnostics(&self) -> Vec<CloseDiagnostic> {
        self.events.closes.lock().clone()
    }
    /// 闭区间按物理页顺序返回，末页号大于文档时自然截断。
    pub fn render(&self, request: RenderRequest) -> Result<Vec<RenderedPage>> {
        self.execute(request, None)?
            .into_iter()
            .map(|item| match item {
                Output::Image(img) => Ok(img),
                _ => Err(worker_error("PDF render task result mismatch")),
            })
            .collect()
    }
    /// 每页只渲染一次，仅把请求的裁片传回宿主。
    pub fn render_crops(
        &self,
        request: RenderRequest,
        crops: &[Vec<CropSpec>],
    ) -> Result<Vec<Vec<CropResult>>> {
        self.render_crops_with_model(request, crops, None)
    }

    /// 仅在旧后端失败时借用宿主原框生成诊断，不复制原模型或向工作进程发送业务字段。
    pub(crate) fn render_crops_with_model(
        &self,
        request: RenderRequest,
        crops: &[Vec<CropSpec>],
        model: Option<&[Vec<RawBlock>]>,
    ) -> Result<Vec<Vec<CropResult>>> {
        let original = if self.mode == RenderBackend::Legacy {
            model
        } else {
            None
        };
        self.execute(
            request,
            Some(CropBatch {
                specs: crops,
                original,
            }),
        )?
        .into_iter()
        .map(|item| match item {
            Output::Crops(crops) => Ok(crops),
            _ => Err(worker_error("PDF render task result mismatch")),
        })
        .collect()
    }
    /// 会话互斥锁等待单独计时，等待者超时不能使正在执行的会话失效。
    fn execute(&self, mut req: RenderRequest, specs: Option<CropBatch<'_>>) -> Result<Vec<Output>> {
        let (start, end) = (req.start_page_id, req.end_page_id);
        if end < start {
            return Ok(vec![]);
        }
        let total = (end - start).saturating_add(1);
        if let Some(c) = specs {
            if req.image_type != ImageType::Pixels {
                return Err(invalid("Visual crops require PIL rendering"));
            }
            if c.specs.len() != total {
                return Err(invalid("Visual crop page count mismatch"));
            }
        }
        req.raster = req.raster.resolved();
        let duration = req.timeout.unwrap_or(self.timeout);
        if duration.is_zero() {
            return Err(invalid("timeout must be positive"));
        }
        let deadline = Instant::now()
            .checked_add(duration)
            .ok_or_else(|| invalid("invalid timeout"))?;
        let _guard = self
            .task
            .try_lock_until(deadline)
            .ok_or_else(|| timeout("PDF render session lock timed out"))?;
        let data = self
            .source
            .lock()
            .clone()
            .ok_or_else(|| worker_error("PDF render session is closed"))?;
        let result = self.run(req, &data, specs, deadline);
        if result.is_err() {
            self.cancelled.store(true, Ordering::Release);
            Lease::release(&self.events, false);
            self.source.lock().take();
        }
        result
    }
    /// 新会话交错分发整页，旧入口使用连续区间，统一按页号收回并核实数量。
    fn run(
        &self,
        req: RenderRequest,
        data: &[u8],
        specs: Option<CropBatch<'_>>,
        deadline: Instant,
    ) -> Result<Vec<Output>> {
        let (start, end) = (req.start_page_id, req.end_page_id);
        let total = (end - start).saturating_add(1);
        let legacy = self.mode == RenderBackend::Legacy;
        let chunk = if !legacy && specs.is_none() {
            4
        } else {
            MIN_PAGES_PER_RENDER_PROCESS
        };
        let count = (total / chunk).clamp(1, self.threads);
        let mut lease = Lease::acquire(self, count, deadline)?;
        let render = |worker: &mut Worker, i: usize, count: usize| {
            let (a, b, step) = if legacy {
                let n = total / count;
                let rem = total % count;
                let offset = i * n + i.min(rem);
                let len = n + usize::from(i < rem);
                (
                    start.saturating_add(offset),
                    start.saturating_add(offset + len - 1),
                    1,
                )
            } else {
                (start.saturating_add(i), end, count)
            };
            let pid = worker.pid();
            let (first, last) = (a.saturating_add(1), b.saturating_add(1));
            let began = Instant::now();
            log::debug!("PDF render worker started: pid={pid}, pages={first}-{last}, step={step}");
            let batch = worker.window(&self.events, data, req, specs, legacy, (a, b, step));
            match &batch {
                Ok((_, loaded)) => log::debug!(
                    "PDF render worker completed: pid={pid}, pages={first}-{last}, images={}, elapsed={:.3}s",
                    loaded.len(),
                    began.elapsed().as_secs_f64()
                ),
                Err(error) => log::debug!(
                    "PDF render worker failed: pid={pid}, pages={first}-{last}, code={}, elapsed={:.3}s",
                    error.code,
                    began.elapsed().as_secs_f64()
                ),
            }
            batch
        };
        let result = lease.run(deadline, &self.cancelled, Some((start, end)), render);
        let batches = result.map_err(|e| {
            if legacy && e.code == "timeout" {
                timeout(format!(
                    "PDF image rendering timeout after {}s for pages {}-{}",
                    req.timeout.unwrap_or(self.timeout).as_secs_f64(),
                    start.saturating_add(1),
                    end.saturating_add(1)
                ))
            } else {
                e
            }
        })?;
        let pages = batches[0].0;
        let mut values: Vec<_> = batches.into_iter().flat_map(|(_, batch)| batch).collect();
        values.sort_unstable_by_key(|v| v.0);
        if values.len() != total.min(pages.saturating_sub(start))
            || values.iter().enumerate().any(|(i, (p, _))| i + start != *p)
        {
            return Err(worker_error("PDF render task result count mismatch"));
        }
        Ok(values.into_iter().map(|(_, v)| v).collect())
    }
    /// 取消后等待已租用的进程和输入被回收，已交付的像素继续有效。
    pub fn cancel(&self) {
        self.close()
    }
    /// 显式关闭可重复调用，唤醒排队任务并等待已打开的文档完成释放。
    pub fn close(&self) {
        self.cancelled.store(true, Ordering::Release);
        wake();
        let _guard = self.task.lock();
        if self.source.lock().take().is_some() {
            Lease::release(&self.events, true)
        }
    }
}
impl Drop for PdfRenderSession {
    /// 保证提前返回的分支也会回收会话。
    fn drop(&mut self) {
        self.close()
    }
}
impl PdfDocument {
    /// 同一文档只创建一个按需会话，第二次调用不会改变初始并发或超时参数。
    pub fn get_render_session(&self, options: SessionOptions) -> Result<&PdfRenderSession> {
        if let Some(s) = self.session.get() {
            return Ok(s);
        }
        let session = PdfRenderSession::new(self.inner.shared_bytes(), options)?;
        Ok(self.session.get_or_init(|| session))
    }
}
/// 进程内渲染不启用表单，与隔离会话和旧批量入口共用单页光栅函数。
pub fn load_images_from_pdf_core(
    data: &[u8],
    start: usize,
    end: Option<usize>,
    options: RasterOptions,
    kind: ImageType,
) -> Result<Vec<RenderedPage>> {
    let doc = PdfDocument::open_internal(data.into(), PdfOptions::default(), false)
        .map_err(read_error)?;
    let stop = end.map_or(doc.page_count(), |p| {
        p.saturating_add(1).min(doc.page_count())
    });
    let options = options.resolved();
    (start..stop)
        .map(|i| images::pdf_page_to_image(&doc.page(i).map_err(read_error)?, options, kind))
        .collect()
}
/// 未显式复用会话时根据环境选择后端，旧模式只在该任务期间持有文档。
pub(crate) fn with_session<T>(
    data: &[u8],
    options: SessionOptions,
    session: Option<&PdfRenderSession>,
    op: impl FnOnce(&PdfRenderSession) -> Result<T>,
) -> Result<T> {
    if let Some(s) = session {
        s.validate_input(data)?;
        return op(s);
    }
    let mode = get_pdf_render_backend()?;
    let mut s = PdfRenderSession::new(data, options)?;
    s.mode = mode;
    op(&s)
}
/// 批量渲染输入的闭区间，可传入已创建的会话复用工作进程。
pub fn load_images_from_pdf_bytes_range(
    data: &[u8],
    request: RenderRequest,
    options: SessionOptions,
    session: Option<&PdfRenderSession>,
) -> Result<Vec<RenderedPage>> {
    let request = RenderRequest {
        timeout: request.timeout.or(options.timeout),
        ..request
    };
    with_session(data, options, session, |s| s.render(request))
}

#[cfg(feature = "validation")]
pub use pool::active_workers;
