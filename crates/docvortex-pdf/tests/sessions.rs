//! 故障注入只影响本测试生成的子进程。要求先生成基准，并在单个测试线程中使用独占额度。
#![cfg(all(unix, feature = "validation"))]
use docvortex_pdf::{PdfDocument, images::*, session::*, visuals::*};
use std::{
    fs,
    path::Path,
    process::Command,
    sync::Arc,
    thread,
    time::{Duration, Instant},
};
/// 从固定样本中读取有重复页和稀疏窗口的真实文档。
fn input() -> Vec<u8> {
    assert_eq!(get_load_images_threads(), 1);
    assert_eq!(get_pdf_render_backend().unwrap(), RenderBackend::Legacy);
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let index: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("output/native/pdf/fixed/index.json")).unwrap())
            .unwrap();
    fs::read(root.join(index[4]["path"].as_str().unwrap())).unwrap()
}
/// 创建有确定期限和单个子进程的会话。
fn new() -> Arc<PdfRenderSession> {
    shutdown_pdf_render_sessions();
    Arc::new(
        PdfRenderSession::new(
            input(),
            SessionOptions {
                threads: Some(1),
                timeout: Some(Duration::from_secs(6)),
            },
        )
        .unwrap(),
    )
}
/// 同一页的低分辨率请求用于缩短异常清理回归。
fn request() -> RenderRequest {
    RenderRequest {
        raster: docvortex_pdf::RasterOptions {
            dpi: Some(32),
            auto_upscale: Some(false),
            ..Default::default()
        },
        ..Default::default()
    }
}
/// 仅向本测试会话显式打开的子进程发送信号。
fn signal(pid: u32, name: &str) -> bool {
    Command::new("/bin/kill")
        .args([name, &pid.to_string()])
        .output()
        .unwrap()
        .status
        .success()
}
/// 先正常打开文档，再挂起空闲进程，使下一次读操作确定性阻塞。
fn paused(s: &PdfRenderSession) -> u32 {
    s.render(request()).unwrap();
    let pid = s.worker_diagnostics()[0].pid;
    assert!(signal(pid, "-STOP"));
    pid
}
/// 确认已发放租约之后再测试并发超时、取消和强制关闭。
fn wait_busy(pid: u32) {
    let limit = Instant::now() + Duration::from_secs(2);
    while !active_workers().contains(&pid) {
        assert!(Instant::now() < limit);
        thread::yield_now()
    }
}
/// 打开、重复、输入验证、缓存交接和关闭后的像素所有权。
#[test]
#[ignore = "依赖固定 PDF 和运行包"]
fn reuse() {
    let session = new();
    assert!(session.validate_input(b"different").is_err());
    let data = input();
    let pages: Vec<_> = [0, 4, 0]
        .into_iter()
        .map(|i| {
            load_images_from_pdf_bytes_range(
                &data,
                RenderRequest {
                    start_page_id: i,
                    end_page_id: i,
                    ..request()
                },
                Default::default(),
                Some(&session),
            )
            .unwrap()
            .remove(0)
        })
        .collect();
    assert_eq!(session.worker_diagnostics().len(), 1);
    assert_eq!(pages[0], pages[2]);
    assert_ne!(pages[0], pages[1]);
    let pid = session.worker_diagnostics()[0].pid;
    session.close();
    session.close();
    assert_eq!(
        session.close_diagnostics(),
        [CloseDiagnostic {
            pid,
            input_released: true,
            worker_terminated: false
        }]
    );
    assert!(
        session
            .render(request())
            .unwrap_err()
            .message
            .contains("closed")
    );
    let doc = PdfDocument::open(data).unwrap();
    let first = doc.get_render_session(Default::default()).unwrap();
    let second = doc
        .get_render_session(SessionOptions {
            threads: Some(1),
            ..Default::default()
        })
        .unwrap();
    assert!(std::ptr::eq(first, second));
    assert_eq!(second.render(request()).unwrap()[0], pages[0]);
    assert_eq!(second.worker_diagnostics()[0].pid, pid);
    doc.close();
    if let PageImageData::Pixels(p) = &pages[0].data {
        assert!(!p.pixels().is_empty())
    } else {
        panic!("预期原始像素")
    }
    shutdown_pdf_render_sessions();
    assert!(!signal(pid, "-0"));
}
/// 任务、租约和同会话互斥锁分别超时，后两者不能触及持有者。
#[test]
#[ignore = "依赖真实子进程信号"]
fn timeouts() {
    let s = new();
    let pid = paused(&s);
    let x = s.clone();
    let active = thread::spawn(move || x.render(request()));
    wait_busy(pid);
    let short = RenderRequest {
        timeout: Some(Duration::from_millis(60)),
        ..request()
    };
    let e = load_images_from_pdf_bytes_range(&input(), short, Default::default(), Some(&s))
        .unwrap_err();
    assert!(e.message.contains("lock timed out"));
    let other = PdfRenderSession::new(input(), Default::default()).unwrap();
    let e = other.render(short).unwrap_err();
    assert!(e.message.contains("budget timed out"));
    assert!(other.worker_diagnostics().is_empty());
    let e =
        load_images_from_pdf_bytes_range(&input(), short, Default::default(), None).unwrap_err();
    assert!(e.message.contains("Close active"));
    assert!(signal(pid, "-CONT"));
    let pages = active.join().unwrap().unwrap();
    assert_eq!(pages, s.render(request()).unwrap());
    assert_eq!(paused(&s), pid);
    let e = s.render(short).unwrap_err();
    assert_eq!(e.code, "timeout");
    assert!(!signal(pid, "-0"));
    assert!(s.close_diagnostics()[0].worker_terminated);
}
/// 人工取消、子进程崩溃与整池撤销均应释放输入与预算，后续请求使用新进程。
#[test]
#[ignore = "依赖真实子进程信号"]
fn interruptions() {
    for mode in ["cancel", "crash", "shutdown"] {
        let s = new();
        let pid = paused(&s);
        let x = s.clone();
        let active = thread::spawn(move || x.render(request()));
        wait_busy(pid);
        match mode {
            "cancel" => s.cancel(),
            "shutdown" => shutdown_pdf_render_sessions(),
            _ => assert!(signal(pid, "-KILL")),
        }
        let e = active.join().unwrap().unwrap_err();
        if mode == "cancel" {
            assert_eq!(e.code, "cancelled")
        } else {
            assert_eq!(e.code, "pdf_render_worker")
        }
        assert!(active_workers().is_empty());
        assert_eq!(
            s.close_diagnostics(),
            [CloseDiagnostic {
                pid,
                input_released: true,
                worker_terminated: true
            }]
        );
        assert!(!signal(pid, "-0"));
        let next = new();
        assert_eq!(next.render(request()).unwrap().len(), 1);
        assert_ne!(next.worker_diagnostics()[0].pid, pid);
    }
    shutdown_pdf_render_sessions()
}
/// 空闲缓存可被其他文档接管，正常交接时释放输入但复用原 PID。
#[test]
#[ignore = "依赖固定 PDF 和运行包"]
fn contention() {
    let s = new();
    let pid = paused(&s);
    let x = s.clone();
    let active = thread::spawn(move || x.render(request()));
    wait_busy(pid);
    let second = Arc::new(PdfRenderSession::new(input(), Default::default()).unwrap());
    let other = second.clone();
    let wait = thread::spawn(move || other.render(request()));
    assert!(signal(pid, "-CONT"));
    assert_eq!(
        active.join().unwrap().unwrap(),
        wait.join().unwrap().unwrap()
    );
    assert_eq!(
        s.close_diagnostics(),
        [CloseDiagnostic {
            pid,
            input_released: true,
            worker_terminated: false
        }]
    );
    assert_eq!(second.worker_diagnostics()[0].pid, pid);
    s.close();
    second.close();
    shutdown_pdf_render_sessions();
}
/// 参数失败、文档打开失败与裁图失败后能再次渲染。
#[test]
#[ignore = "依赖固定 PDF 和运行包"]
fn errors() {
    let s = new();
    assert!(PdfRenderSession::new(b"".as_slice(), Default::default()).is_err());
    let broken = PdfRenderSession::new(&b"bad"[..], Default::default()).unwrap();
    assert!(broken.render(request()).is_err());
    assert!(active_workers().is_empty());
    assert!(s.render_crops(request(), &[]).is_err());
    assert!(
        s.render(RenderRequest {
            timeout: Some(Duration::ZERO),
            ..request()
        })
        .is_err()
    );
    assert!(
        s.render(RenderRequest {
            start_page_id: 99,
            end_page_id: 100,
            ..request()
        })
        .unwrap()
        .is_empty()
    );
    let spec = CropSpec {
        index: 1,
        angle: 90,
        bbox: None,
        kind: "image".into(),
    };
    let error = s.render_crops(request(), &[vec![spec]]).unwrap_err();
    assert_eq!(error.code, "pdf_render_worker");
    assert_eq!(
        error.message,
        "PDF render worker ValueError: PDF visual asset geometry invalid: page=0, block=1, error=invalid bbox"
    );
    assert_eq!(
        s.validate_input(&input()).unwrap_err().message,
        "PDF render session input does not match"
    );
    let next = new();
    assert!(next.render(request()).is_ok());
    shutdown_pdf_render_sessions();
}

/// 用实际工作进程检验告警状态快照，检查到的是控制器终止进程之前的状态。
#[test]
#[ignore = "依赖真实进程与独占测试日志"]
fn diagnostics() {
    use std::sync::Mutex;

    struct Records(Mutex<Vec<String>>);
    impl log::Log for Records {
        /// 仅捕获渲染池自己的事件。
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.target().starts_with("docvortex_pdf::session")
        }
        /// 进程与控制器可能在不同线程报告调试信息。
        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata()) {
                self.0.lock().unwrap().push(record.args().to_string());
            }
        }
        /// 内存记录无需刷新。
        fn flush(&self) {}
    }
    static CAPTURE: Records = Records(Mutex::new(Vec::new()));
    log::set_logger(&CAPTURE).unwrap();
    log::set_max_level(log::LevelFilter::Debug);
    let s = new();
    let pid = paused(&s);
    let err = s
        .render(RenderRequest {
            timeout: Some(Duration::from_millis(90)),
            ..request()
        })
        .unwrap_err();
    assert_eq!(err.code, "timeout");
    let broken = PdfRenderSession::new(&b"broken"[..], Default::default()).unwrap();
    assert!(broken.render(request()).is_err());
    log::set_max_level(log::LevelFilter::Off);
    let events = CAPTURE.0.lock().unwrap();
    for term in ["worker started:", "worker completed:", "worker failed:"] {
        assert!(
            events
                .iter()
                .any(|e| e.contains(term) && e.contains("pages=1-1")),
            "{events:?}"
        );
    }
    let timeout = events
        .iter()
        .find(|e| e.contains("image rendering timed out:"))
        .unwrap();
    assert!(
        timeout.contains(&format!(
            "pid={pid}, state=running, alive=true, exit_code=None"
        )),
        "{timeout}"
    );
    assert!(!signal(pid, "-0"));
}

/// 正在切换文档时旧会话必须等到工作进程确认已释放。旧会话再次关闭不能影响新持有者。
#[test]
#[ignore = "依赖固定 PDF 和真实子进程信号"]
fn eviction_acknowledgement() {
    let old = new();
    let pid = paused(&old);
    let new = Arc::new(PdfRenderSession::new(input(), Default::default()).unwrap());
    let render = new.clone();
    let work = thread::spawn(move || render.render(request()));
    wait_busy(pid);
    let release = old.clone();
    let (send, receive) = std::sync::mpsc::channel();
    let closing = thread::spawn(move || {
        release.close();
        send.send(()).unwrap();
    });
    assert_eq!(
        receive.recv_timeout(Duration::from_millis(65)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    );
    assert!(old.close_diagnostics().is_empty());
    assert!(signal(pid, "-CONT"));
    closing.join().unwrap();
    let first = work.join().unwrap().unwrap();
    assert_eq!(
        old.close_diagnostics(),
        [CloseDiagnostic {
            pid,
            input_released: true,
            worker_terminated: false
        }]
    );
    assert_eq!(new.worker_diagnostics()[0].pid, pid);
    old.cancel();
    assert_eq!(new.render(request()).unwrap(), first);
    new.close();
    shutdown_pdf_render_sessions();
}

/// 关闭旧输入的确认失败和打开新输入失败均要归还预算，旧会话可重新打开其原件。
#[test]
#[ignore = "依赖固定 PDF 和真实子进程信号"]
fn failed_handover() {
    for fail_close in [true, false] {
        let old = new();
        let expected = old.render(request()).unwrap();
        let pid = old.worker_diagnostics()[0].pid;
        let data = if fail_close {
            assert!(signal(pid, "-STOP"));
            input()
        } else {
            b"not a document".to_vec()
        };
        let new = PdfRenderSession::new(data, Default::default()).unwrap();
        let work = thread::spawn(move || new.render(request()));
        if fail_close {
            wait_busy(pid);
            assert!(signal(pid, "-KILL"));
        }
        assert_eq!(work.join().unwrap().unwrap_err().code, "pdf_render_worker");
        assert!(active_workers().is_empty());
        assert_eq!(
            old.close_diagnostics(),
            [CloseDiagnostic {
                pid,
                input_released: true,
                worker_terminated: fail_close
            }]
        );
        assert_eq!(old.render(request()).unwrap(), expected);
        assert_ne!(old.worker_diagnostics().last().unwrap().pid, pid);
    }
    shutdown_pdf_render_sessions();
}
