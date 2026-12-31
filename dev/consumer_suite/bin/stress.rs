use docvortex::pdf::{
    RasterOptions,
    images::{ImageType, RenderedPage},
    session::*,
};
use std::{
    fs,
    io::{self, Write},
    path::PathBuf,
    sync::{Arc, Barrier},
    thread,
    time::Duration,
};

/// 小分辨率全页渲染同时验证像素归属和闭区间的顺序。
fn pages(a: usize, b: usize) -> RenderRequest {
    RenderRequest {
        start_page_id: a,
        end_page_id: b,
        raster: RasterOptions {
            dpi: Some(28),
            auto_upscale: Some(false),
            ..Default::default()
        },
        timeout: Some(Duration::from_secs(24)),
        ..Default::default()
    }
}
/// 由沙盒外的验证程序检查指定工作进程确实属于此实例，再执行暂停、恢复或故障注入。
fn action(kind: &str, pid: u32) {
    println!("action {kind} {pid}");
    io::stdout().flush().unwrap();
    let mut msg = String::new();
    io::stdin().read_line(&mut msg).unwrap();
    assert_eq!(msg.trim(), "done");
}
/// 强制一个在途任务持续等待，检查同会话锁、跨会话额度、取消、超时和重新打开。
fn fault(data: &[u8], target: &[RenderedPage], mode: &str) {
    let s = Arc::new(PdfRenderSession::new(data, Default::default()).unwrap());
    assert!(s.render(pages(0, 0)).unwrap() == target[0..1]);
    let pid = s.worker_diagnostics()[0].pid;
    action("pause", pid);
    let copy = s.clone();
    let short = RenderRequest {
        timeout: Some(Duration::from_millis(40)),
        ..pages(0, 0)
    };
    let mode_timeout = mode == "timeout";
    let handle = thread::spawn(move || {
        copy.render(RenderRequest {
            timeout: Some(Duration::from_millis(if mode_timeout {
                500
            } else {
                12000
            })),
            ..pages(0, 2)
        })
    });
    thread::sleep(Duration::from_millis(35));
    let e = s.render(short).unwrap_err();
    assert!(
        e.code == "timeout" && e.message.contains("lock timed out"),
        "{e:?}"
    );
    let other = PdfRenderSession::new(data, Default::default()).unwrap();
    let e = other.render(short).unwrap_err();
    assert!(
        e.code == "timeout" && e.message.contains("budget timed out"),
        "{e:?}"
    );
    assert!(other.worker_diagnostics().is_empty());
    match mode {
        "cancel" => s.cancel(),
        "crash" => action("crash", pid),
        "timeout" => {}
        "shutdown" => shutdown_pdf_render_sessions(),
        "resume" => action("resume", pid),
        _ => unreachable!(),
    }
    let answer = handle.join().unwrap();
    if mode == "resume" {
        assert!(answer.unwrap() == target[0..3]);
        s.close();
        assert!(s.close_diagnostics()[0].input_released);
        assert!(!s.close_diagnostics()[0].worker_terminated);
    } else {
        let e = answer.unwrap_err();
        let expected = match mode {
            "cancel" => "cancelled",
            "timeout" => "timeout",
            _ => "pdf_render_worker",
        };
        assert_eq!(e.code, expected);
        assert_eq!(
            s.close_diagnostics(),
            [CloseDiagnostic {
                pid,
                input_released: true,
                worker_terminated: true
            }]
        );
    }
    s.close();
    s.close();
    let next = PdfRenderSession::new(data, Default::default()).unwrap();
    assert!(next.render(pages(2, 2)).unwrap() == target[2..3]);
    let next_pid = next.worker_diagnostics()[0].pid;
    assert_eq!(next_pid == pid, mode == "resume");
    next.close();
    shutdown_pdf_render_sessions();
    action("empty", 0);
    println!("recovered {mode}");
}
/// 同时开始多个独立文档，每份重入同一会话，跨窗口比较已保存的独立参考位图。
fn concurrent(inputs: &[(Vec<u8>, Vec<RenderedPage>)], round: usize) -> usize {
    let gate = Barrier::new(inputs.len());
    thread::scope(|scope| {
        let mut jobs = Vec::new();
        for (idx, (data, target)) in inputs.iter().enumerate() {
            let entry = &gate;
            jobs.push(scope.spawn(move || {
                let s = PdfRenderSession::new(data.as_slice(), Default::default()).unwrap();
                s.validate_input(data).unwrap();
                assert!(s.validate_input(b"wrong").is_err());
                entry.wait();
                let mut n = 0;
                let limit = target.len().min(14);
                let mut saved = Vec::new();
                for j in 0..5 {
                    let first = (round + idx + j * 5) % (target.len() - limit + 1);
                    let last = (first + limit - 1).min(target.len() - 1);
                    let batch = s.render(pages(first, last)).unwrap();
                    n += batch.len();
                    saved.push((first, last, batch));
                }
                s.close();
                assert!(
                    s.close_diagnostics()
                        .iter()
                        .all(|o| o.input_released && !o.worker_terminated)
                );
                for (first, last, batch) in saved {
                    assert!(batch == target[first..=last], "order {idx} {first} {last}");
                }
                n
            }));
        }
        jobs.into_iter().map(|j| j.join().unwrap()).sum::<usize>()
    })
}
/// 使用公开 SDK 和随包发行的工作进程，对照单进程原地读取的全部像素。
fn main() {
    docvortex::set_runtime_dir(PathBuf::from(std::env::args_os().nth(1).unwrap())).unwrap();
    let data: Vec<_> = fs::read_to_string("inputs.txt")
        .unwrap()
        .lines()
        .map(|f| {
            let bytes = fs::read(f).unwrap();
            fs::remove_file(f).unwrap();
            let control =
                load_images_from_pdf_core(&bytes, 0, None, pages(0, 0).raster, ImageType::Pixels)
                    .unwrap();
            assert!(!control.is_empty());
            (bytes, control)
        })
        .collect();
    if get_load_images_threads() == 1 {
        for _ in 0..3 {
            for mode in ["resume", "cancel", "crash", "timeout", "shutdown"] {
                fault(&data[0].0, &data[0].1, mode);
            }
        }
    } else {
        let mut total = 0;
        for (bytes, control) in &data {
            let batch = load_images_from_pdf_bytes_range(
                bytes,
                pages(0, control.len() + 3),
                Default::default(),
                None,
            )
            .unwrap();
            assert!(batch == *control);
            total += batch.len();
        }
        shutdown_pdf_render_executor();
        shutdown_pdf_render_sessions();
        action("empty", 0);
        for round in 0..5 {
            total += concurrent(&data, round);
        }
        shutdown_pdf_render_sessions();
        action("empty", 0);
        println!("matched {total} pages");
    }
}
