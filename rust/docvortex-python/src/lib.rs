//! DocVortex 的 CPython 稳定 ABI 适配层。文档业务逻辑位于无 Python 依赖的 Rust SDK。
#![forbid(unsafe_code)]
use pyo3::prelude::*;

mod archive;
mod content;
mod evidence;
mod imaging;
mod models;
mod pagination;
mod pdf;
mod primitives;
mod render;
mod sdk;
mod session;
mod text;

static OWNER: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

/// 在接触共享工作进程、PDFium 或线程锁前拒绝继承的运行时。
fn check_process() -> PyResult<()> {
    if *OWNER.get_or_init(std::process::id) != std::process::id() {
        return Err(pyo3::exceptions::PyRuntimeError::new_err(
            "Inherited DocVortex runtime after fork; use spawn",
        ));
    }
    Ok(())
}

/// 使用现有 Rust 命令处理参数，避免解析错误直接退出宿主解释器。
#[pyfunction]
fn cli_run(py: Python<'_>, args: Vec<std::ffi::OsString>) -> PyResult<u8> {
    check_process()?;
    Ok(py.detach(|| docvortex_cli::run(args)))
}

/// 注册同一版本的 SDK 接口与私有调用协议。
#[pymodule]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    check_process()?;
    module.add("OWNER_PID", std::process::id())?;
    module.add("PROTOCOL_VERSION", 56u32)?;
    module.add_function(wrap_pyfunction!(cli_run, module)?)?;
    sdk::register(module)?;
    models::register(module)?;
    evidence::register(module)?;
    pagination::register(module)?;
    archive::register(module)?;
    session::register(module)?;
    pdf::register(module)?;
    content::register(module)?;
    render::register(module)?;
    imaging::register(module)?;
    primitives::register(module)
}
