//! 对外只返回安全可输出的 URI 注解，不执行动作。
use super::*;
use docvortex_schema::{LinkPolicy, sanitize_hyperlink_target};
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PdfLinkAnnotation {
    pub target: String,
    pub bboxes: Vec<Box4>,
    pub source_index: usize,
}
impl PdfPage<'_> {
    /// 仅保留默认外部协议且通过统一校验的链接。
    pub fn get_link_annotations(&self) -> Result<Vec<PdfLinkAnnotation>> {
        Ok(self
            .inner
            .uri_links()
            .map_err(read_error)?
            .into_iter()
            .filter_map(|l| {
                let target =
                    sanitize_hyperlink_target(&l.target, LinkPolicy::default())?.to_string();
                Some(PdfLinkAnnotation {
                    target,
                    bboxes: l.bboxes,
                    source_index: l.source_index,
                })
            })
            .collect())
    }
    /// 可见签名的视觉坐标按上、左、下、右排序。
    pub fn get_signature_bboxes(&self) -> Result<Vec<Box4>> {
        self.inner.signature_regions().map_err(read_error)
    }
}
impl PdfDocument {
    /// 按原始注解序号读取指定页的外部链接。
    pub fn get_page_link_annotations(&self, index: usize) -> Result<Vec<PdfLinkAnnotation>> {
        self.page(index).map_err(read_error)?.get_link_annotations()
    }
    /// 获取指定页带有效外观的签名区域。
    pub fn get_page_signature_bboxes(&self, index: usize) -> Result<Vec<Box4>> {
        self.page(index).map_err(read_error)?.get_signature_bboxes()
    }
}
