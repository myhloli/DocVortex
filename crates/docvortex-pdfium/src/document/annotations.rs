//! 只读 PDFium 可见注解。原生指针、注解句柄和表单回调都不穿越页面生命周期。
use super::*;
use docvortex_core::{
    extraction::{page_size, visual_box, visual_point},
    geometry::{clip, ordered},
};
use std::ptr::null_mut;

const HIDDEN_FLAGS: i32 = 1 | 2 | 32;
#[derive(Debug, Clone)]
pub struct UriLink {
    pub target: String,
    pub bboxes: Vec<[f64; 4]>,
    pub source_index: usize,
}
/// 按视觉顺序排列各区域，保留多行链接的分离边界。
fn sort(boxes: &mut [[f64; 4]]) {
    boxes.sort_by(|a, b| {
        [1, 0, 3, 2]
            .into_iter()
            .map(|i| a[i].total_cmp(&b[i]))
            .find(|v| !v.is_eq())
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}
impl PdfPage<'_> {
    /// 对页面外的边界做裁剪，并拒绝非有限坐标。
    fn visible_region(&self, rect: RectF) -> Option<[f64; 4]> {
        let b = [rect.left, rect.bottom, rect.right, rect.top].map(f64::from);
        if !b.iter().all(|x| x.is_finite()) {
            return None;
        }
        let frame = self.geometry.bbox.into();
        let rot = self.geometry.rotation;
        clip(
            Some(visual_box(ordered(b), frame, rot)),
            page_size(frame, rot).into(),
        )
    }
    /// 在持锁期间读取可见 URI 动作，返回独立 UTF-8 字符串。
    unsafe fn target(&self, link: Handle) -> Option<String> {
        let api = &self.document.rt.api;
        unsafe {
            let ptr = NonNull::new((api.FPDFLink_GetAnnot)(self.handle.as_ptr(), link))?.as_ptr();
            let annot = OwnedHandle {
                ptr,
                close: api.FPDFPage_CloseAnnot,
            };
            if (api.FPDFAnnot_GetFlags)(annot.ptr) & HIDDEN_FLAGS != 0 {
                return None;
            }
            let action = (api.FPDFLink_GetAction)(link);
            if action.is_null() || (api.FPDFAction_GetType)(action) != 3 {
                return None;
            }
            let doc = self.document.handle.as_ptr();
            let n = (api.FPDFAction_GetURIPath)(doc, action, null_mut(), 0);
            if n <= 1 || n as usize > self.document.data.len().max(1_048_576) {
                return None;
            }
            let mut data = vec![0u8; n as usize];
            let actual = (api.FPDFAction_GetURIPath)(doc, action, data.as_mut_ptr().cast(), n);
            if actual <= 1 || actual > n {
                return None;
            }
            data.truncate(actual as usize - 1);
            String::from_utf8(data).ok()
        }
    }
    /// 优先采纳各个有效 Quad，缺少时才回读注解矩形。
    unsafe fn regions(&self, link: Handle) -> Vec<[f64; 4]> {
        let api = &self.document.rt.api;
        let frame = self.geometry.bbox.into();
        let rot = self.geometry.rotation;
        let page = page_size(frame, rot).into();
        let mut regions = Vec::new();
        unsafe {
            for i in 0..(api.FPDFLink_CountQuadPoints)(link) {
                let mut quad = [0f32; 8];
                if (api.FPDFLink_GetQuadPoints)(link, i, &mut quad) == 0
                    || !quad.iter().all(|x| x.is_finite())
                {
                    continue;
                }
                let (mut x, mut y, mut r, mut b) = (
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::NEG_INFINITY,
                );
                for p in quad.as_chunks::<2>().0 {
                    let (u, v) = visual_point((p[0].into(), p[1].into()), frame, rot);
                    x = x.min(u);
                    y = y.min(v);
                    r = r.max(u);
                    b = b.max(v);
                }
                if let Some(rect) = clip(Some([x, y, r, b]), page)
                    && !regions.contains(&rect)
                {
                    regions.push(rect);
                }
            }
            if regions.is_empty() {
                let mut rect = RectF::default();
                if (api.FPDFLink_GetAnnotRect)(link, &mut rect) != 0 {
                    regions.extend(self.visible_region(rect))
                }
            }
        }
        sort(&mut regions);
        regions
    }
    /// 按枚举顺序提取外部动作，隐藏或无可见区域的注解仍占用来源序号。
    pub fn uri_links(&self) -> Result<Vec<UriLink>> {
        let _lock = pdfium_guard()?;
        let api = &self.document.rt.api;
        let mut links = vec![];
        let mut pos = 0;
        // SAFETY: PDFium 迭代位置严格递增，所有借用在文档和页面释放前结束。
        unsafe {
            for source_index in 0.. {
                let before = pos;
                let mut link = null_mut();
                if (api.FPDFLink_Enumerate)(self.handle.as_ptr(), &mut pos, &mut link) == 0
                    || pos <= before
                {
                    break;
                }
                if link.is_null() {
                    continue;
                }
                let Some(target) = self.target(link) else {
                    continue;
                };
                let bboxes = self.regions(link);
                if !bboxes.is_empty() {
                    links.push(UriLink {
                        target,
                        bboxes,
                        source_index,
                    })
                }
            }
        }
        Ok(links)
    }
    /// 通过表单继承优先识别签名，未知类型时仅接受 FT 字符串精确等于 Sig 的字段。
    unsafe fn signature(&self, annot: Handle) -> Option<[f64; 4]> {
        let a = &self.document.rt.api;
        unsafe {
            if (a.FPDFAnnot_GetSubtype)(annot) != 20
                || (a.FPDFAnnot_GetFlags)(annot) & HIDDEN_FLAGS != 0
            {
                return None;
            }
            let field = self.document.form.as_ref().map_or(0, |f| {
                (a.FPDFAnnot_GetFormFieldType)(f.handle.as_ptr(), annot)
            });
            if field != 7 {
                let mut buf = [0u16; 4];
                if field > 0
                    || (a.FPDFAnnot_GetStringValue)(annot, c"FT".as_ptr(), buf.as_mut_ptr(), 8) != 8
                    || buf != [83, 105, 103, 0]
                {
                    return None;
                }
            }
            if (a.FPDFAnnot_GetAP)(annot, 0, null_mut(), 0) <= 2 {
                return None;
            }
            let mut rect = RectF::default();
            if (a.FPDFAnnot_GetRect)(annot, &mut rect) == 0 {
                return None;
            }
            self.visible_region(rect)
        }
    }
    /// 收集可见且有普通外观流的签名框，缺损字段不阻断其他注解。
    pub fn signature_regions(&self) -> Result<Vec<[f64; 4]>> {
        let _lock = pdfium_guard()?;
        let api = &self.document.rt.api;
        let mut regions = vec![];
        // SAFETY: 每个注解都由作用域守卫释放一次，表单由页面的父文档持有。
        unsafe {
            for i in 0..(api.FPDFPage_GetAnnotCount)(self.handle.as_ptr()) {
                let ptr = (api.FPDFPage_GetAnnot)(self.handle.as_ptr(), i);
                if ptr.is_null() {
                    continue;
                }
                let annot = OwnedHandle {
                    ptr,
                    close: api.FPDFPage_CloseAnnot,
                };
                regions.extend(self.signature(annot.ptr));
            }
        }
        sort(&mut regions);
        Ok(regions)
    }
}
