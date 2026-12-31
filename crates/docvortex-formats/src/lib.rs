//! 文档格式分析器，对外输出 Model 2.0 原始页。
#![forbid(unsafe_code)]
pub mod csv;
pub type RawPages = Vec<Vec<docvortex_schema::RawBlock>>;
pub mod detection;
pub mod filetypes;
pub mod iwa;
pub mod package;

/// HTML 文档的原始 URI 与可读资源根。远程图片只保留受限引用，不发起网络请求。
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HtmlSourceContext {
    pub source_uri: Option<String>,
    pub local_resource_root: Option<std::path::PathBuf>,
    pub transport_encoding: Option<String>,
}

#[cfg(feature = "validation")]
#[doc(hidden)]
pub mod validation {
    use std::{cell::RefCell, collections::BTreeMap};
    thread_local! {static LIMITS:RefCell<BTreeMap<String,usize>>=const{RefCell::new(BTreeMap::new())};}
    struct Reset(BTreeMap<String, usize>);
    impl Drop for Reset {
        /// 即使被测逻辑异常退出，也保证嵌套验证不污染后续样本。
        fn drop(&mut self) {
            LIMITS.set(std::mem::take(&mut self.0));
        }
    }
    /// 仅在验收构建临时缩紧单测预算，产品构建完全不引入测试状态。
    pub fn with_limits<T>(params: BTreeMap<String, usize>, run: impl FnOnce() -> T) -> T {
        let _reset = Reset(LIMITS.replace(params));
        run()
    }
    /// 显式向受限文档的临时工作线程传递本次测试覆盖。
    pub(crate) fn snapshot() -> BTreeMap<String, usize> {
        LIMITS.with_borrow(Clone::clone)
    }
    /// 禁止验证代码放大产品硬限制。
    pub(super) fn limit(key: &str, default: usize) -> usize {
        LIMITS.with_borrow(|b| b.get(key).copied().unwrap_or(default).min(default))
    }
}
/// 读取固定格式上限，非验收构建可内联为常量。
#[inline]
pub fn limit(key: &str, default: usize) -> usize {
    #[cfg(feature = "validation")]
    {
        validation::limit(key, default)
    }
    #[cfg(not(feature = "validation"))]
    {
        let _ = key;
        default
    }
}
pub mod epub;
pub mod html;
pub mod images;
mod markup;
pub mod mhtml;

pub mod tex;
