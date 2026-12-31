//! 独立发行目录定位。显式配置优先，其次使用可执行文件所在的安装目录。
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static INSTALL_ROOT: OnceLock<PathBuf> = OnceLock::new();

/// 在第一次访问原生库前固定当前进程使用的目录，禁止在运行中替换运行库。
pub fn set_runtime_dir(path: impl AsRef<Path>) -> io::Result<&'static Path> {
    let path = path.as_ref().canonicalize()?;
    if !path.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "DocVortex runtime root must be a directory",
        ));
    }
    let installed = INSTALL_ROOT.get_or_init(|| path.clone());
    if *installed != path {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "DocVortex runtime directory already selected",
        ));
    }
    Ok(installed)
}

/// SDK 宿主可传入显式目录，发行包默认从 bin 上一级寻找 lib 和 resources。
pub fn runtime_dir() -> io::Result<&'static Path> {
    if let Some(root) = INSTALL_ROOT.get() {
        return Ok(root);
    }
    if let Some(root) = std::env::var_os("DOCVORTEX_RUNTIME_DIR") {
        return set_runtime_dir(root);
    }
    let exe = std::env::current_exe()?;
    let bin = exe
        .parent()
        .ok_or_else(|| io::Error::other("Missing DocVortex executable directory"))?;
    set_runtime_dir(if bin.ends_with("bin") {
        bin.parent().unwrap_or(bin)
    } else {
        bin
    })
}

/// 编译时固定各目标平台的原生库摘要，安装目录不能自行替换校验依据。
pub fn library(root: &Path, name: &str) -> io::Result<(PathBuf, String)> {
    use std::env::consts::{ARCH, DLL_PREFIX, DLL_SUFFIX, OS};
    let sources: serde_json::Value = serde_json::from_str(include_str!("runtime.json"))?;
    let target = format!("{OS}-{ARCH}");
    let digest = sources[&target][name]["digest"].as_str().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!("Unsupported {name} runtime for {target}"),
        )
    })?;
    Ok((
        root.join("lib")
            .join(format!("{DLL_PREFIX}{name}{DLL_SUFFIX}")),
        digest.to_owned(),
    ))
}
