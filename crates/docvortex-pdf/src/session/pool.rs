//! 全局先进先出队列。只在分配和归还时持有池锁，通信与大图像读取不阻塞其他会话。
use super::*;
use protocol::{Reply, read_frame, write_frame};
use std::{
    collections::VecDeque,
    io::{BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::LazyLock,
};

struct Process {
    child: Mutex<Child>,
    pid: u32,
    cache: Mutex<Option<Arc<Events>>>,
    stopped: AtomicBool,
}
impl Process {
    /// 仅凭内容所有者标识重用文档，避免两个并发会话互相持有。
    fn owns(&self, owner: &Arc<Events>) -> bool {
        self.cache
            .lock()
            .as_ref()
            .is_some_and(|x| Arc::ptr_eq(x, owner))
    }
    /// 工作进程释放输入或退出后只登记一次确认。
    fn released(&self, terminated: bool) {
        self.record(self.cache.lock().take(), terminated)
    }
    /// 发布已完成的输入释放记录，确认后才允许下一份文档接管。
    fn record(&self, owner: Option<Arc<Events>>, terminated: bool) {
        if let Some(e) = owner {
            e.closes.lock().push(CloseDiagnostic {
                pid: self.pid,
                input_released: true,
                worker_terminated: terminated,
            });
            AVAILABLE.notify_all();
        }
    }
    /// 终止后等待回收，阻塞中的管道读写由内核唤醒。
    fn stop(&self) {
        self.stop_for(None)
    }
    /// 交接超时时在同一把锁内核实所有者并终止，防止误杀刚接管的其他文档。
    fn stop_for(&self, expected: Option<&Arc<Events>>) {
        let mut cache = self.cache.lock();
        if let Some(e) = expected
            && !cache.as_ref().is_some_and(|x| Arc::ptr_eq(x, e))
        {
            return;
        }
        let mut child = self.child.lock();
        if !self.stopped.swap(true, Ordering::AcqRel) {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
        self.record(cache.take(), true);
    }
    /// 超时时先读取进程活性和退出原因，再回收租约，避免记录到控制器自己发送的终止信号。
    fn diagnostic(&self, finished: bool) -> String {
        let status = self.child.lock().try_wait();
        let state = if finished { "finished" } else { "running" };
        let (alive, code) = match status {
            Ok(None) => ("true", None),
            Ok(Some(exit)) => {
                let code = exit.code();
                #[cfg(unix)]
                let code = {
                    use std::os::unix::process::ExitStatusExt;
                    code.or_else(|| exit.signal().map(|sig| -sig))
                };
                ("false", code)
            }
            Err(_) => ("unknown", None),
        };
        let code = code.map_or_else(|| "None".to_owned(), |n| n.to_string());
        format!(
            "pid={}, state={state}, alive={alive}, exit_code={code}",
            self.pid
        )
    }
    /// 检测外部终止，避免把失效管道留给下一批任务。
    fn alive(&self) -> bool {
        !self.stopped.load(Ordering::Acquire) && matches!(self.child.lock().try_wait(), Ok(None))
    }
}
pub(super) struct Worker {
    process: Arc<Process>,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    serial: u64,
    pages: usize,
}
impl Drop for Worker {
    /// 丢弃没有归还池的工作进程时同时回收原生句柄和进程资源。
    fn drop(&mut self) {
        self.process.stop()
    }
}
/// 离线安装从运行包目录找子程序，开发构建从 Cargo 可执行文件同级找，不走 PATH。
fn executable() -> Result<PathBuf> {
    let root = docvortex_core::runtime::runtime_dir()?;
    let bin = format!("docvortex-pdf-worker{}", std::env::consts::EXE_SUFFIX);
    let installed = root.join("bin").join(&bin);
    if installed.is_file() {
        return Ok(installed);
    }
    if let Some(dir) = std::env::current_exe()?.parent() {
        let candidate = dir.join(&bin);
        if candidate.is_file() {
            return Ok(candidate);
        }
        if (dir.ends_with("examples") || dir.ends_with("deps"))
            && let Some(parent) = dir.parent()
        {
            let candidate = parent.join(&bin);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Err(worker_error(format!(
        "PDF render worker not found: {}",
        installed.display()
    )))
}
impl Worker {
    /// 仅在当前租约内报告实际承担该段页面的工作进程。
    pub(super) fn pid(&self) -> u32 {
        self.process.pid
    }
    /// 子进程固定继承当前 SDK 的运行库目录，父进程修改渲染参数则逐次通过请求传递。
    fn spawn() -> Result<Self> {
        let mut child = Command::new(executable()?)
            .arg(std::process::id().to_string())
            .env(
                "DOCVORTEX_RUNTIME_DIR",
                docvortex_core::runtime::runtime_dir()?,
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| worker_error(format!("PDF render worker start failed: {e}")))?;
        let input = child.stdin.take().expect("piped stdin");
        let output = BufReader::new(child.stdout.take().expect("piped stdout"));
        let process = Arc::new(Process {
            pid: child.id(),
            child: Mutex::new(child),
            cache: Mutex::default(),
            stopped: AtomicBool::new(false),
        });
        Ok(Self {
            process,
            input,
            output,
            serial: 0,
            pages: 0,
        })
    }
    /// 每个连接的请求严格递增且一问一答，任何失配都会丢弃该连接。
    fn call(&mut self, req: &Request, data: &[u8]) -> Result<Reply> {
        self.serial = self.serial.wrapping_add(1);
        let mut exchange = || {
            write_frame(&mut self.input, self.serial, req)?;
            self.input.write_all(data)?;
            self.input.flush()?;
            read_frame(&mut self.output)
        };
        let (id, reply) = (exchange)()
            .map_err(|e| worker_error(format!("PDF render worker disconnected: {e}")))?;
        if id != self.serial {
            return Err(worker_error("PDF render protocol acknowledgement mismatch"));
        }
        if let Reply::Failed(e) = reply {
            return Err(worker_error(format!("PDF render worker: {e}")));
        }
        Ok(reply)
    }
    /// 释放旧文档后才允许复用进程，关闭必须由子进程显式确认。
    pub(super) fn close(&mut self) -> Result<()> {
        if self.process.cache.lock().is_none() {
            return Ok(());
        }
        if !matches!(self.call(&Request::Close, &[])?, Reply::Released) {
            return Err(worker_error(
                "PDF render close acknowledgement lacks input release",
            ));
        }
        self.process.released(false);
        self.pages = 0;
        Ok(())
    }
    /// 匹配同一会话时复用已打开的 PDFium 文档，其他情况下先关闭再打开。
    pub(super) fn open(&mut self, events: &Arc<Events>, data: &[u8]) -> Result<usize> {
        if !self.process.owns(events) {
            self.close()?;
            {
                let mut cache = self.process.cache.lock();
                if self.process.stopped.load(Ordering::Acquire) {
                    return Err(worker_error("PDF render worker lease was revoked"));
                }
                *cache = Some(events.clone());
            }
            let Reply::Opened(page_count) = self.call(&Request::Open(data.len()), data)? else {
                return Err(worker_error("PDF render open acknowledgement mismatch"));
            };
            self.pages = page_count;
            events.opens.lock().push(WorkerDiagnostic {
                pid: self.process.pid,
                document_opens: 1,
                page_count,
            });
        }
        Ok(self.pages)
    }
    /// 当前租约只处理分配的页号，旧分片入口在交还进程前关闭文档。
    pub(super) fn window(
        &mut self,
        events: &Arc<Events>,
        data: &[u8],
        request: RenderRequest,
        crops: Option<CropBatch<'_>>,
        legacy: bool,
        (first, last, step): (usize, usize, usize),
    ) -> Result<(usize, Vec<(usize, Output)>)> {
        let pages = self.open(events, data)?;
        let mut loaded = Vec::new();
        if pages != 0 {
            for p in (first..=last.min(pages - 1)).step_by(step) {
                loaded.push((p, self.page(p, request, crops)?));
            }
        }
        if legacy {
            self.close()?;
        }
        Ok((pages, loaded))
    }
    /// 逐页读取，不在子进程内累计整个文档的位图。
    fn page(
        &mut self,
        index: usize,
        request: RenderRequest,
        crops: Option<CropBatch<'_>>,
    ) -> Result<Output> {
        let offset = index - request.start_page_id;
        let specs = crops.map(|batch| batch.specs[offset].as_slice());
        let kind = request.image_type;
        let reply = self.call(
            &Request::Page {
                index,
                options: request.raster,
                kind,
                crops: specs.map(Vec::from),
            },
            &[],
        )?;
        if let Reply::CropFailed(position, error) = reply {
            let spec = specs
                .and_then(|row| row.get(position))
                .ok_or_else(|| worker_error("PDF render task result mismatch"))?;
            if let Some(model) = crops.and_then(|batch| batch.original) {
                let block = model
                    .get(offset)
                    .and_then(|row| row.get(spec.index))
                    .ok_or_else(|| worker_error("PDF render task result mismatch"))?;
                return Err(error.page_error(index, spec, block));
            }
            return Err(worker_error(error.session_message(index, spec.index)));
        }
        reply.output(&mut self.output, kind, specs.is_some())
    }
}
#[derive(Default)]
struct Pool {
    idle: Vec<Worker>,
    busy: Vec<Arc<Process>>,
    queue: VecDeque<u64>,
    mode: Option<RenderBackend>,
}
static POOL: LazyLock<Mutex<Pool>> = LazyLock::new(Mutex::default);
static AVAILABLE: Condvar = Condvar::new();
static NEXT: AtomicU64 = AtomicU64::new(0);
/// 唤醒正在等待租约的任务，取消可从其他线程直接发出。
pub(super) fn wake() {
    let _guard = POOL.lock();
    AVAILABLE.notify_all();
}
/// 仅回收目标模式的进程，撤销活动租约时不会复用断开的管道。
fn shutdown(mode: RenderBackend) {
    let mut pool = POOL.lock();
    if pool.mode == Some(mode) {
        pool.idle.clear();
        for proc in &pool.busy {
            proc.stop()
        }
        AVAILABLE.notify_all();
    }
}
/// 强制清理会话池，可在后台渲染尚未结束时调用。
pub fn shutdown_pdf_render_sessions() {
    shutdown(RenderBackend::Session)
}
/// 收回旧分片后端资源，不影响正在使用的会话后端。
pub fn shutdown_pdf_render_executor() {
    shutdown(RenderBackend::Legacy)
}

#[derive(Default)]
pub(super) struct Lease {
    workers: Vec<Worker>,
    reusable: bool,
}
impl Pool {
    /// 后端切换只允许回收空闲进程，不能中断另一个正在使用的文档。
    fn compatible(&self, mode: RenderBackend) -> Result<()> {
        if self.mode.is_some_and(|m| m != mode) && !self.busy.is_empty() {
            return Err(worker_error(match mode {
                RenderBackend::Legacy => {
                    "Close active PDF render sessions before using the legacy render pool"
                }
                RenderBackend::Session => {
                    "Wait for legacy PDF render tasks before using render sessions"
                }
            }));
        }
        Ok(())
    }
    /// 优先已打开目标文档的进程，其次选择未缓存输入的进程。
    fn next(&mut self, events: &Arc<Events>) -> Result<Worker> {
        while !self.idle.is_empty() {
            let index = self
                .idle
                .iter()
                .position(|w| w.process.owns(events))
                .or_else(|| {
                    self.idle
                        .iter()
                        .position(|w| w.process.cache.lock().is_none())
                })
                .unwrap_or(0);
            let worker = self.idle.remove(index);
            if worker.process.alive() {
                return Ok(worker);
            }
        }
        Worker::spawn()
    }
    /// 等待第一个预算单位，后续单位只取当前可用份额，避免占用一个再等另一个。
    fn wait(
        pool: &mut parking_lot::MutexGuard<'_, Self>,
        session: &PdfRenderSession,
        ticket: u64,
        deadline: Instant,
        cap: usize,
    ) -> Result<()> {
        loop {
            if session.cancelled.load(Ordering::Acquire) {
                return Err(cancelled());
            }
            if Instant::now() >= deadline {
                return Err(timeout("PDF render worker budget timed out"));
            }
            pool.compatible(session.mode)?;
            if pool.queue.front() == Some(&ticket) && pool.busy.len() < cap {
                return Ok(());
            }
            AVAILABLE.wait_until(pool, deadline);
        }
    }
}
impl Lease {
    /// 预算覆盖打开、渲染与关闭三个阶段，出错时析构器逐个归还。
    pub(super) fn acquire(
        session: &PdfRenderSession,
        count: usize,
        deadline: Instant,
    ) -> Result<Self> {
        let mut lease = Self::default();
        let cap = get_load_images_threads().clamp(1, max_workers());
        let mut pool = POOL.lock();
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        pool.queue.push_back(id);
        let result = Pool::wait(&mut pool, session, id, deadline, cap);
        pool.queue.retain(|&t| t != id);
        AVAILABLE.notify_all();
        result?;
        if pool.mode != Some(session.mode) {
            pool.idle.clear();
            pool.mode = Some(session.mode);
        }
        let limit = if pool.queue.is_empty() {
            count.min(cap - pool.busy.len())
        } else {
            1
        };
        for _ in 0..limit {
            let w = pool.next(&session.events)?;
            pool.busy.push(w.process.clone());
            lease.workers.push(w);
        }
        Ok(lease)
    }
    /// 关闭本会话空闲输入；若正在被另一会话接管，等待其确认释放或限时回收。
    pub(super) fn release(events: &Arc<Events>, graceful: bool) {
        let until = Instant::now() + Duration::from_secs(1);
        let mut mine = Self::default();
        {
            let mut pool = POOL.lock();
            while let Some(i) = pool.idle.iter().position(|w| w.process.owns(events)) {
                let worker = pool.idle.remove(i);
                pool.busy.push(worker.process.clone());
                mine.workers.push(worker);
            }
        }
        if graceful && !mine.workers.is_empty() {
            let _ = mine.run(until, &AtomicBool::new(false), None, |w, _, _| w.close());
        }
        drop(mine);
        let mut pool = POOL.lock();
        while let Some(p) = pool.busy.iter().find(|p| p.owns(events)).cloned() {
            if Instant::now() >= until {
                p.stop_for(Some(events));
            } else {
                AVAILABLE.wait_until(
                    &mut pool,
                    until.min(Instant::now() + Duration::from_millis(10)),
                );
            }
        }
    }
    /// 独立线程负责阻塞管道通信，控制线程监测统一截止时间、取消与撤销，失败时等待所有子任务退出。
    pub(super) fn run<T: Send>(
        &mut self,
        deadline: Instant,
        cancel: &AtomicBool,
        pages: Option<(usize, usize)>,
        task: impl Fn(&mut Worker, usize, usize) -> Result<T> + Sync,
    ) -> Result<Vec<T>> {
        let count = self.workers.len();
        let processes: Vec<_> = self.workers.iter().map(|w| w.process.clone()).collect();
        self.reusable = false;
        let result = thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let task = &task;
            let mut tasks = Vec::with_capacity(count);
            for (index, worker) in self.workers.iter_mut().enumerate() {
                let send = tx.clone();
                tasks.push(scope.spawn(move || {
                    let value = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        task(worker, index, count)
                    }))
                    .unwrap_or_else(|_| Err(worker_error("PDF render controller failed")));
                    let _ = send.send(value);
                }));
            }
            drop(tx);
            let result = (|| {
                let mut values = Vec::with_capacity(count);
                loop {
                    if cancel.load(Ordering::Acquire) {
                        return Err(cancelled());
                    }
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return Err(timeout("PDF render session timed out"));
                    }
                    if processes.iter().any(|p| p.stopped.load(Ordering::Acquire)) {
                        return Err(worker_error("PDF render worker lease was revoked"));
                    }
                    if values.len() == count {
                        if processes.iter().any(|p| !p.alive()) {
                            return Err(worker_error("PDF render worker exited"));
                        }
                        return Ok(values);
                    }
                    match rx.recv_timeout(remaining.min(Duration::from_millis(10))) {
                        Ok(result) => values.push(result?),
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(_) => return Err(worker_error("PDF render worker disconnected")),
                    }
                }
            })();
            if let Err(e) = &result
                && e.code == "timeout"
                && let Some((start, end)) = pages
                && log::log_enabled!(log::Level::Warn)
            {
                let states = processes
                    .iter()
                    .zip(&tasks)
                    .map(|(p, t)| p.diagnostic(t.is_finished()))
                    .collect::<Vec<_>>();
                log::warn!(
                    "PDF image rendering timed out: parent_pid={}, pages={}-{}, workers=[{}]",
                    std::process::id(),
                    start.saturating_add(1),
                    end.saturating_add(1),
                    states.join("; ")
                );
            }
            if result.is_err() {
                for p in &processes {
                    p.stop()
                }
            }
            result
        });
        self.reusable = result.is_ok();
        result
    }
}
impl Drop for Lease {
    /// 只归还健康且完成整批确认的工作进程；移除预算占用后再唤醒等待者。
    fn drop(&mut self) {
        let mut pool = POOL.lock();
        for worker in self.workers.drain(..) {
            pool.busy.retain(|p| !Arc::ptr_eq(p, &worker.process));
            if self.reusable && worker.process.alive() {
                pool.idle.push(worker)
            }
        }
        AVAILABLE.notify_all();
    }
}

/// 故障注入仅针对当前测试进程已经租用的 PID，不依赖操作系统全局进程列表。
#[cfg(feature = "validation")]
pub fn active_workers() -> Vec<u32> {
    POOL.lock().busy.iter().map(|p| p.pid).collect()
}
