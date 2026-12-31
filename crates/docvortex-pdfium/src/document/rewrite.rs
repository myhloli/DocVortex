//! 仅向新建的 PDFium 文档导入选定页面并保存至内存，源文档没有写入操作。
use super::*;
use std::ffi::c_ulong;
#[repr(C)]
struct Writer {
    version: i32,
    write: unsafe extern "C" fn(*mut Writer, Handle, c_ulong) -> i32,
    data: Vec<u8>,
    failed: bool,
}
/// FPDF_FILEWRITE 的前两项为 C ABI，余下字段归本次调用所有；在回调内传递失败码，避免跨 ABI 展开。
unsafe extern "C" fn write_block(dest: *mut Writer, src: Handle, len: c_ulong) -> i32 {
    if dest.is_null() {
        return 0;
    }
    if len == 0 {
        return 1;
    }
    // SAFETY: 回调仅由同一保存调用同步触发；输入在复制完成前由 PDFium 保活。
    unsafe {
        let sink = &mut *dest;
        let n = len as usize;
        if sink.failed
            || src.is_null()
            || n > isize::MAX as usize
            || sink.data.try_reserve(n).is_err()
        {
            sink.failed = true;
            return 0;
        }
        sink.data
            .extend_from_slice(std::slice::from_raw_parts(src.cast::<u8>(), n));
        1
    }
}
impl PdfDocument {
    /// 将合法的零基页号按传入顺序导入新文档。空数组明确返回空结果，防止 PDFium 将其解释为整本。
    pub fn import_pages(&self, indices: &[usize]) -> Result<Vec<u8>> {
        if indices.is_empty() {
            return Ok(vec![]);
        }
        let indices: Vec<i32> = indices
            .iter()
            .map(|&i| {
                if i < self.pages {
                    Ok(i as i32)
                } else {
                    Err(PdfError::Page(i))
                }
            })
            .collect::<Result<_>>()?;
        let _lock = pdfium_guard()?;
        let api = &self.rt.api;
        // SAFETY: 新文档与回调缓冲在导入和保存期间独占，源文档始终有效。
        unsafe {
            let ptr = (api.FPDF_CreateNewDocument)();
            if ptr.is_null() {
                return Err(PdfError::Operation("create PDF document"));
            }
            let out = OwnedHandle {
                ptr,
                close: api.FPDF_CloseDocument,
            };
            let imported = (api.FPDF_ImportPagesByIndex)(
                out.ptr,
                self.handle.as_ptr(),
                indices.as_ptr(),
                indices.len() as _,
                0,
            );
            self.rt.font.check().map_err(PdfError::Font)?;
            if imported == 0 {
                return Err(PdfError::Operation("import PDF pages"));
            }
            let mut sink = Writer {
                version: 1,
                write: write_block,
                data: vec![],
                failed: false,
            };
            let ok = (api.FPDF_SaveAsCopy)(out.ptr, std::ptr::addr_of_mut!(sink).cast(), 0);
            self.rt.font.check().map_err(PdfError::Font)?;
            if ok == 0 || sink.failed {
                return Err(PdfError::Operation("save PDF copy"));
            }
            Ok(sink.data)
        }
    }
}
