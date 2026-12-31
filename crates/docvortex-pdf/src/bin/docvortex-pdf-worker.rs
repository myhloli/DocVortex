//! PDFium 批量渲染的独立宿主，协议由同版本 SDK 管理。
#![forbid(unsafe_code)]

/// 父进程可能在绘制中退出，也可能有其他进程持有写端。这两种情况不能依赖下一次读管道。
#[cfg(unix)]
fn watch_parent() -> std::io::Result<()> {
    use rustix::process::getppid;
    use std::{thread, time::Duration};

    // 单独运行时不绑定宿主。由启动者传入身份可覆盖子进程开始执行前宿主已退出的情况。
    let Some(id) = std::env::args().nth(1) else {
        return Ok(());
    };
    let parent: i32 = id.parse().map_err(std::io::Error::other)?;
    thread::Builder::new()
        .name("pdf-parent".into())
        .spawn(move || {
            while getppid().is_some_and(|pid| pid.as_raw_pid() == parent) {
                thread::sleep(Duration::from_millis(250));
            }
            std::process::exit(1);
        })?;
    Ok(())
}

/// 正常关闭仍由管道 EOF 触发，进程监视仅用于直接宿主意外退出。
fn main() -> std::io::Result<()> {
    #[cfg(unix)]
    watch_parent()?;
    docvortex_pdf::session::serve_worker()
}
