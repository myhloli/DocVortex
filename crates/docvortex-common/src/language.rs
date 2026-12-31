//! Magika 文件与代码语言识别。模型嵌入在 crate 中，运行时只加载发行目录内的原生库。
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DetectionError {
    #[error("Cannot locate ONNX Runtime: {0}")]
    Io(#[from] std::io::Error),
    #[error("ONNX Runtime SHA256 mismatch")]
    Checksum,
    #[error("Cannot initialize ONNX Runtime: {0}")]
    Runtime(#[from] ort::Error),
    #[error("Magika: {0}")]
    Magika(#[from] magika::Error),
}

static SESSION: Mutex<Option<magika::Session>> = Mutex::new(None);
static LOADED: OnceLock<()> = OnceLock::new();

/// 首次初始化先校验独立运行库，沿用 CPU 算子内四线程和算子间单线程策略。
fn init() -> Result<magika::Session, DetectionError> {
    if LOADED.get().is_none() {
        let (file, digest) =
            docvortex_core::runtime::library(crate::runtime_dir()?, "onnxruntime")?;
        let hash = hex::encode(Sha256::digest(std::fs::read(&file)?));
        if hash != digest {
            return Err(DetectionError::Checksum);
        }
        ort::init_from(file)?.with_telemetry(false).commit();
        let _ = LOADED.set(());
    }
    Ok(magika::Session::builder()
        .with_intra_threads(4)
        .with_inter_threads(1)
        .build()?)
}

/// 串行复用已初始化的分类器，失败不污染下一次请求。
fn classify(
    f: impl FnOnce(&mut magika::Session) -> magika::Result<magika::FileType>,
) -> Result<&'static str, DetectionError> {
    let mut session = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if session.is_none() {
        *session = Some(init()?);
    }
    Ok(f(session.as_mut().expect("initialized"))?.info().label)
}

/// 使用内存内容判断 Magika 原始标签。
pub fn identify_bytes(bytes: &[u8]) -> Result<&'static str, DetectionError> {
    classify(|s| s.identify_content_sync(bytes))
}

/// 路径输入通过文件特征抽样，避免为判型加载整份大文件。
pub fn identify_path(path: &Path) -> Result<&'static str, DetectionError> {
    classify(|s| s.identify_file_sync(path))
}

/// 代码片段为空、未知或模型不可用时，保持原版纯文本降级。
pub fn guess_code_language(text: &str) -> &'static str {
    if text.is_empty() {
        return "txt";
    }
    match identify_bytes(text.as_bytes()) {
        Ok("unknown") | Err(_) => "txt",
        Ok(lang) => lang,
    }
}

/// 从以 UTF-16 为边界的宿主读取正文。保留合法代理对和真实替换字符，只丢弃孤立代理项。
pub fn remove_invalid_surrogates(units: &[u16]) -> String {
    char::decode_utf16(units.iter().copied())
        .filter_map(Result::ok)
        .collect()
}

#[cfg(test)]
mod tests {
    /// 代理对、孤立码元和实际的 Unicode 替换字符必须分别处理。
    #[test]
    fn utf16_content() {
        assert_eq!(
            super::remove_invalid_surrogates(&[0xdfff, 0x41, 0xfffd, 0xd83d, 0xde00, 0xd800]),
            "A�😀"
        )
    }
    use super::*;

    /// 验证空输入的默认值不需要推理环境。
    #[test]
    fn empty_language() {
        assert_eq!(guess_code_language(""), "txt");
    }
}
