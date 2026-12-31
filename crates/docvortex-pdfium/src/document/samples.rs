//! 分类只采集原始码、字体和绘制信息。文字抑制探测结束后始终还原原始绘制模式。
use super::*;
use docvortex_core::classification_visuals::{Candidates, candidates};
struct Changed<'a> {
    api: &'a Api,
    items: Vec<(Handle, i32)>,
}
impl Changed<'_> {
    /// 倒序还原已经修改的文字对象，即使某一个对象失败仍继续处理其他对象。
    fn restore(&mut self) -> bool {
        let mut ok = true;
        for (ptr, mode) in self.items.drain(..).rev() {
            // SAFETY: 当前页面和运行库仍由最外层锁保活。
            ok &= unsafe { (self.api.FPDFTextObj_SetTextRenderMode)(ptr, mode) } != 0;
        }
        ok
    }
}
impl Drop for Changed<'_> {
    /// 渲染或内存分配中途退出时也必须复位文字绘制。
    fn drop(&mut self) {
        self.restore();
    }
}
impl PdfPage<'_> {
    /// 以实际页面边界获取分类文本，不应用字形修复或字符去重。
    pub fn classification_text(&self) -> Result<(String, crate::classification::RawPage)> {
        let rt = self.document.rt;
        self.with_text(|ptr, count| {
            if count > 4_000_000 {
                return Err(PdfError::Limit("characters per page"));
            }
            let (l, b, r, t) = self.geometry.bbox;
            let bounded = rt.api.FPDFText_GetBoundedText;
            // SAFETY: 使用同一文字页先询问 UTF-16 单元数量再回读，忽略孤立代理项。
            unsafe {
                let n = bounded(ptr, l, t, r, b, std::ptr::null_mut(), 0);
                if n > 16_000_000 {
                    return Err(PdfError::Limit("bounded text"));
                }
                let mut data = vec![0u16; n.max(0) as usize];
                if n > 0 {
                    bounded(ptr, l, t, r, b, data.as_mut_ptr(), n);
                }
                let text = char::decode_utf16(data)
                    .filter_map(std::result::Result::ok)
                    .collect();
                let records = crate::classification::read(
                    [rt.chars[0], rt.chars[10], rt.chars[14], rt.chars[4]],
                    ptr as usize,
                    count,
                )?;
                Ok((text, records))
            }
        })
    }
    /// 以原生文字的可见性和联合覆盖面积计算图片上的字符候选，不公开文字对象地址。
    pub fn image_text_candidates(&self, images: &[[f64; 4]], overlap: f64) -> Result<Candidates> {
        let rt = self.document.rt;
        let frame = self.geometry.bbox.into();
        let rotation = self.geometry.rotation;
        self.with_text(|ptr, count| {
            let mut functions = rt.objects.clone();
            functions.extend([
                rt.chars[8],
                rt.api.FPDFPageObj_GetFillColor as usize,
                rt.api.FPDFPageObj_GetStrokeColor as usize,
            ]);
            // SAFETY: 在持锁的同一原生页面内完成地址匹配，结果只包含坐标。
            unsafe {
                let vis = crate::objects::read_text_visibility(
                    functions,
                    self.handle.as_ptr() as usize,
                    frame,
                    rotation,
                    15,
                )?;
                let data = crate::classification::read_image_text(
                    [rt.chars[0], rt.chars[7], rt.chars[3]],
                    ptr as usize,
                    count,
                )?;
                candidates(&data, frame, rotation, images, &vis, overlap)
                    .ok_or(PdfError::Operation("invalid image text snapshot"))
            }
        })
    }
    /// 关闭可见文字的着色行为，并保留原有文字裁剪。生成逐像素二值差分。
    pub fn text_paint_difference(&self, scale: f64) -> Result<(Vec<u8>, usize, usize)> {
        let _lock = pdfium_guard()?;
        let rt = self.document.rt;
        let api = &rt.api;
        let full = [self.geometry.width, self.geometry.height].map(|x| (x * scale).ceil() as u32);
        let render = || self.render_pixels(full, [0, 0, full[0], full[1]], false, false);
        let before = render()?;
        // SAFETY: 只修改本次读出的文字节点，修改记录在锁与页释放前恢复。
        let objects = unsafe {
            crate::objects::read_objects(rt.objects.clone(), self.handle.as_ptr() as usize, 1, 15)?
        };
        let mut changed = Changed {
            api,
            items: Vec::with_capacity(objects.len()),
        };
        let after = (|| {
            for (p, _, _, _, _) in objects {
                let ptr = p as Handle;
                unsafe {
                    let mode = (api.FPDFTextObj_GetTextRenderMode)(ptr);
                    if matches!(mode,0..=2|4..=6) {
                        if (api.FPDFTextObj_SetTextRenderMode)(ptr, if mode >= 4 { 7 } else { 3 })
                            == 0
                        {
                            return Err(PdfError::Operation("Cannot suppress PDF text painting"));
                        }
                        changed.items.push((ptr, mode))
                    }
                }
            }
            render()
        })();
        if !changed.restore() {
            return Err(PdfError::Operation("Cannot restore PDF text painting"));
        }
        let after = after?;
        let pixels = before
            .as_chunks::<3>()
            .0
            .iter()
            .zip(after.as_chunks::<3>().0)
            .map(|(a, b)| if a == b { 0 } else { 255 })
            .collect();
        Ok((pixels, full[0] as usize, full[1] as usize))
    }
}
