//! 内存文档持有源字节，页面借用文档，文本和像素快照不再借用原生指针。
use crate::{Box4, Fonts, Record, RectF, objects::Matrix, runtime::*};
use std::{collections::HashMap, ffi::CString, ptr::NonNull, sync::Arc};

mod annotations;
mod nodes;
mod samples;
pub use annotations::UriLink;
pub use nodes::{Bitmap, ImageMetadata, NodeKind, PageNode, PathSegments};
struct FormEnvironment {
    handle: NonNull<std::ffi::c_void>,
    _config: Box<FormConfig>,
}
pub struct PdfDocument {
    form: Option<FormEnvironment>,
    data: Arc<[u8]>,
    handle: NonNull<std::ffi::c_void>,
    rt: &'static Runtime,
    pages: usize,
}
pub struct PdfPage<'a> {
    document: &'a PdfDocument,
    handle: NonNull<std::ffi::c_void>,
    pub index: usize,
    pub geometry: PageGeometry,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageGeometry {
    pub width: f64,
    pub height: f64,
    pub bbox: Box4,
    pub rotation: i32,
}

#[derive(Debug, Clone)]
pub struct TextSnapshot {
    pub records: Vec<Record>,
    pub fonts: Fonts,
    pub unicode_errors: HashMap<usize, u32>,
    /// 以页内从一开始的文字对象编号为键，绝不向上层传递原生地址。
    pub visibility: HashMap<usize, (bool, Option<[f64; 4]>)>,
    /// 由后续不透明矩形覆盖的文字序号。上层确认资源未启用透明混合后方可剔除。
    pub covered: Vec<usize>,
    /// 某些绘制对象不包含可映射字符，仍须记录资源混合歧义。
    pub has_covered_objects: bool,
    pub paint_visible: HashMap<usize, bool>,
}

#[derive(Debug, Clone)]
pub struct RgbImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct PageObject {
    pub bounds: Option<[f64; 4]>,
    pub matrix: Matrix,
    pub parent: Matrix,
    pub depth: usize,
    pub clip: Option<[f64; 4]>,
}

/// 给临时的文本页与位图绑定对应关闭函数，提前返回时也在原生锁内释放。
struct OwnedHandle {
    ptr: Handle,
    close: unsafe extern "system" fn(Handle),
}

impl Drop for OwnedHandle {
    /// 临时句柄始终在创建它的持锁作用域内销毁。
    fn drop(&mut self) {
        unsafe {
            (self.close)(self.ptr);
        }
    }
}

impl PdfDocument {
    /// 保持入参字节的稳定存储至文档关闭，拒绝无法打开的输入。
    pub fn open(data: impl Into<Arc<[u8]>>) -> Result<Self> {
        Self::open_with_forms(data, false)
    }
    /// 按调用方约定在第一页加载前初始化只读表单，普通文字快照无需表单时可以跳过。
    pub fn open_with_forms(data: impl Into<Arc<[u8]>>, forms: bool) -> Result<Self> {
        let rt = runtime()?;
        let data = data.into();
        let _guard = pdfium_guard()?;
        // SAFETY: 传入字节不会被移动或修改，所有句柄受同库全局锁约束。
        unsafe {
            let ptr =
                (rt.api.FPDF_LoadMemDocument64)(data.as_ptr().cast(), data.len(), std::ptr::null());
            let handle =
                NonNull::new(ptr).ok_or_else(|| PdfError::Open((rt.api.FPDF_GetLastError)()))?;
            let mut doc = Self {
                form: None,
                data,
                handle,
                rt,
                pages: 0,
            };
            let pages = (rt.api.FPDF_GetPageCount)(ptr);
            if pages <= 0 {
                return Err(PdfError::Open((rt.api.FPDF_GetLastError)()));
            }
            rt.font.check().map_err(PdfError::Font)?;
            doc.pages = pages as usize;
            if forms && (rt.api.FPDF_GetFormType)(ptr) != 0 {
                let mut config = Box::new(FormConfig {
                    version: 2,
                    callbacks: [std::ptr::null_mut(); 16],
                    xfa_disabled: 0,
                    extended: [std::ptr::null_mut(); 17],
                });
                if let Some(handle) =
                    NonNull::new((rt.api.FPDFDOC_InitFormFillEnvironment)(ptr, &mut *config))
                {
                    doc.form = Some(FormEnvironment {
                        handle,
                        _config: config,
                    });
                }
            }
            Ok(doc)
        }
    }
    /// 返回文档字节的只读视图。
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }
    /// 为隔离渲染会话共享源数据的只读所有权，避免为每次申请复制整份文档。
    pub fn shared_bytes(&self) -> Arc<[u8]> {
        self.data.clone()
    }
    /// 返回物理页数。
    pub fn page_count(&self) -> usize {
        self.pages
    }
    /// 不加载页面对象时按页号读取实际渲染宽高，保留 PDFium 的单精度取值。
    pub fn render_size(&self, index: usize) -> Result<[f64; 2]> {
        if index >= self.pages {
            return Err(PdfError::Page(index));
        }
        let _lock = pdfium_guard()?;
        let mut size = [0f32; 2];
        // SAFETY: FS_SIZEF 为连续的两个 float，写入范围和页号均已核验。
        if unsafe {
            (self.rt.api.FPDF_GetPageSizeByIndexF)(self.handle.as_ptr(), index as i32, &mut size)
        } == 0
        {
            return Err(PdfError::Page(index));
        }
        Ok(size.map(f64::from))
    }
    /// 通过原生接口辨别使用空口令也能打开的加密文档。
    pub fn is_encrypted(&self) -> Result<bool> {
        let _lock = pdfium_guard()?;
        // SAFETY: 文档在整个调用中有效且持有全局锁。
        Ok(unsafe { (self.rt.api.FPDF_GetSecurityHandlerRevision)(self.handle.as_ptr()) } >= 0)
    }
    /// 从 PDF Info 字典读取 UTF-16LE 字段，元数据读取不加载页面。
    pub fn metadata(&self, key: &str) -> Result<Option<String>> {
        let tag =
            CString::new(key).map_err(|_| PdfError::Operation("metadata key contains NUL"))?;
        let _lock = pdfium_guard()?;
        let read = self.rt.api.FPDF_GetMetaText;
        let h = self.handle.as_ptr();
        // SAFETY: 先探测长度并验证偶数和上限，再传入匹配的对齐缓冲区。
        unsafe {
            let bytes = read(h, tag.as_ptr(), std::ptr::null_mut(), 0);
            if bytes <= 2 {
                return Ok(None);
            }
            if !bytes.is_multiple_of(2) || bytes > 16 * 1024 * 1024 {
                return Err(PdfError::Limit("PDF Info field"));
            }
            let mut value = vec![0u16; bytes as usize / 2];
            if read(h, tag.as_ptr(), value.as_mut_ptr().cast(), bytes) != bytes {
                return Err(PdfError::Operation("metadata changed while reading"));
            }
            Ok(Some(String::from_utf16_lossy(&value[..value.len() - 1])))
        }
    }
    /// 使用 0 基页号加载单页，父文档在所有子页面销毁前保持有效。
    pub fn page(&self, index: usize) -> Result<PdfPage<'_>> {
        if index >= self.pages {
            return Err(PdfError::Page(index));
        }
        let _lock = pdfium_guard()?;
        let api = &self.rt.api;
        // SAFETY: 索引已检查，未完成构建时及时回收页面。
        unsafe {
            let p = (api.FPDF_LoadPage)(self.handle.as_ptr(), index as i32);
            let handle = NonNull::new(p).ok_or(PdfError::Page(index))?;
            let mut rect = RectF::default();
            let width = (api.FPDF_GetPageWidthF)(p) as f64;
            let height = (api.FPDF_GetPageHeightF)(p) as f64;
            let rotation = (api.FPDFPage_GetRotation)(p) * 90;
            if (api.FPDF_GetPageBoundingBox)(p, &mut rect) == 0
                || !width.is_finite()
                || !height.is_finite()
                || width <= 0.
                || height <= 0.
            {
                (api.FPDF_ClosePage)(p);
                return Err(PdfError::Page(index));
            }
            if let Some(form) = &self.form {
                (api.FORM_OnAfterLoadPage)(p, form.handle.as_ptr())
            }
            let page = PdfPage {
                document: self,
                handle,
                index,
                geometry: PageGeometry {
                    width,
                    height,
                    rotation,
                    bbox: (
                        rect.left as f64,
                        rect.bottom as f64,
                        rect.right as f64,
                        rect.top as f64,
                    ),
                },
            };
            self.rt.font.check().map_err(PdfError::Font)?;
            Ok(page)
        }
    }
}

impl Drop for PdfDocument {
    /// 释放文档后才归还内存输入；子进程不触碰继承的指针。
    fn drop(&mut self) {
        if let Ok(_guard) = pdfium_guard() {
            unsafe {
                if let Some(form) = self.form.take() {
                    (self.rt.api.FPDFDOC_ExitFormFillEnvironment)(form.handle.as_ptr())
                }
                (self.rt.api.FPDF_CloseDocument)(self.handle.as_ptr());
            }
        }
    }
}
impl Drop for PdfPage<'_> {
    /// 文档借用保证关闭页面时父句柄尚未失效。
    fn drop(&mut self) {
        if let Ok(_guard) = pdfium_guard() {
            unsafe {
                if let Some(form) = &self.document.form {
                    (self.document.rt.api.FORM_OnBeforeClosePage)(
                        self.handle.as_ptr(),
                        form.handle.as_ptr(),
                    )
                }
                (self.document.rt.api.FPDF_ClosePage)(self.handle.as_ptr());
            }
        }
    }
}
impl PdfPage<'_> {
    /// 在锁内加载文字页并执行只读操作。闭包返回后立即释放，不把子句柄暴露给 SDK。
    fn with_text<T>(&self, read: impl FnOnce(Handle, usize) -> Result<T>) -> Result<T> {
        let _lock = pdfium_guard()?;
        let rt = self.document.rt;
        let api = &rt.api;
        // SAFETY: 子对象由当前作用域管理，父页面和动态库在闭包退出前保持有效。
        unsafe {
            let ptr = (api.FPDFText_LoadPage)(self.handle.as_ptr());
            if ptr.is_null() {
                return Err(PdfError::Operation("load text page"));
            }
            let _page = OwnedHandle {
                ptr,
                close: api.FPDFText_ClosePage,
            };
            let count = (api.FPDFText_CountChars)(ptr);
            if count < 0 {
                return Err(PdfError::Operation("count characters"));
            }
            let value = read(ptr, count as usize)?;
            rt.font.check().map_err(PdfError::Font)?;
            Ok(value)
        }
    }
    /// 仅核验疑似行尾连字符的原始索引，防止将任意控制字符误作连字符。
    pub fn confirmed_hyphens(&self, indices: &[usize]) -> Result<Vec<usize>> {
        self.with_text(|ptr, count| {
            let mut hits = vec![];
            for &index in indices {
                // SAFETY: 文字页句柄只在受锁闭包内借用，索引已按原始字符数检查。
                if index < count
                    && unsafe { (self.document.rt.api.FPDFText_IsHyphen)(ptr, index as i32) } == 1
                {
                    hits.push(index)
                }
            }
            Ok(hits)
        })
    }
    /// 只读取计数，避免在预检之前分配逐字几何。
    pub fn char_count(&self) -> Result<usize> {
        self.with_text(|_, count| Ok(count))
    }
    /// 在文字页销毁前批量提取字符和字形，句柄统一映射为页内稳定编号。
    pub fn text_snapshot(&self) -> Result<TextSnapshot> {
        self.text_snapshot_options(true, false)
    }
    /// 读取完整或精简几何并按需收集文字绘制、裁剪和透明度证据。
    pub fn text_snapshot_options(
        &self,
        extended: bool,
        visible_only: bool,
    ) -> Result<TextSnapshot> {
        let rt = self.document.rt;
        let api = &rt.api;
        self.with_text(|ptr, count| {
            if count > 4_000_000 {
                return Err(PdfError::Limit("characters per page"));
            }
            let mut errors = HashMap::new();
            // SAFETY: 地址来自同一运行库，read_characters 严格按 count 读取。
            let (mut records, fonts) = unsafe {
                crate::read_characters(
                    rt.chars.clone(),
                    ptr as usize,
                    count,
                    extended,
                    &mut errors,
                )?
            };
            let mut ids = HashMap::new();
            let mut queries = Vec::new();
            for (index, r) in records.iter_mut().enumerate() {
                if r.7 != 0 {
                    r.7 = *ids.entry(r.7).or_insert_with(|| {
                        queries.push((index, r.8));
                        queries.len()
                    });
                }
            }
            let paint_visible = if records.iter().any(|r| r.8 == Some(3)) {
                let colors = [
                    api.FPDFText_GetFillColor as usize,
                    api.FPDFText_GetStrokeColor as usize,
                ];
                // SAFETY: 字符索引来自本次快照，两个取色函数均与文字页 ABI 匹配。
                let values =
                    unsafe { crate::text_colors::read_visible(colors, ptr as usize, &queries)? };
                values
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| (i + 1, v))
                    .collect()
            } else {
                HashMap::new()
            };
            let mut visibility = HashMap::new();
            let mut covered = vec![];
            let mut has_covered_objects = false;
            if visible_only {
                let mut funcs = rt.objects.clone();
                funcs.extend([
                    rt.chars[8],
                    api.FPDFPageObj_GetFillColor as usize,
                    api.FPDFPageObj_GetStrokeColor as usize,
                    api.FPDFPageObj_GetBounds as usize,
                    api.FPDFPath_CountSegments as usize,
                    api.FPDFPath_GetDrawMode as usize,
                ]);
                // SAFETY: 对象树和文字页属于同一页，原生地址仅在此处用于反查编号。
                let (items, roots, texts) = unsafe {
                    crate::objects::read_text_visibility_with_roots(
                        funcs,
                        self.handle.as_ptr() as usize,
                        self.geometry.bbox.into(),
                        self.geometry.rotation,
                        15,
                    )?
                };
                if !texts.is_empty() {
                    // SAFETY: roots 的每个对象均来自同一存活页面，调用方仍持有全局锁。
                    let covers: Vec<_> = roots
                        .into_iter()
                        .filter_map(|(order, obj)| {
                            unsafe { api.opaque_rectangle(obj, self.geometry) }.map(|b| (order, b))
                        })
                        .collect();
                    if !covers.is_empty() {
                        let all =
                            docvortex_core::rule_graphics::overpainted_addresses(&texts, &covers);
                        has_covered_objects = !all.is_empty();
                        covered = all
                            .into_iter()
                            .filter_map(|o| ids.get(&o).copied())
                            .collect();
                    }
                }
                for (object, admitted, clip) in items {
                    if let Some(id) = ids.get(&object) {
                        visibility.insert(*id, (admitted, clip));
                    }
                }
            }
            Ok(TextSnapshot {
                records,
                fonts,
                unicode_errors: errors,
                visibility,
                paint_visible,
                covered,
                has_covered_objects,
            })
        })
    }
    /// 按 PDFium 对象种类读取矩阵、剪裁和边界，不向 SDK 暴露内部句柄。
    pub fn objects(&self, kind: i32) -> Result<Vec<PageObject>> {
        let _lock = pdfium_guard()?;
        let rt = self.document.rt;
        // SAFETY: 读取对象边界时仍持有原页面，离开方法后只保留几何量。
        let items = unsafe {
            crate::objects::read_objects(
                rt.objects.clone(),
                self.handle.as_ptr() as usize,
                kind,
                30,
            )?
        };
        let mut out = Vec::with_capacity(items.len());
        for (obj, matrix, parent, depth, clip) in items {
            let (mut l, mut b, mut r, mut t) = (0., 0., 0., 0.);
            let ok = unsafe {
                (rt.api.FPDFPageObj_GetBounds)(obj as Handle, &mut l, &mut b, &mut r, &mut t)
            };
            out.push(PageObject {
                matrix,
                parent,
                depth,
                clip,
                bounds: (ok != 0).then_some([l as f64, b as f64, r as f64, t as f64]),
            });
        }
        rt.font.check().map_err(PdfError::Font)?;
        Ok(out)
    }

    /// 以原页面点数乘以缩放因子，向上取整得到栅格尺寸。
    pub fn render(&self, scale: f64) -> Result<RgbImage> {
        let width = (self.geometry.width * scale).ceil();
        let height = (self.geometry.height * scale).ceil();
        if !(1.0..=i32::MAX as f64).contains(&width) || !(1.0..=i32::MAX as f64).contains(&height) {
            return Err(PdfError::Limit("invalid page scale"));
        }
        self.render_region(
            [width as u32, height as u32],
            [0, 0, width as u32, height as u32],
        )
    }

    /// 仅分配目标区域像素，允许超长页面逐条带读取；输出紧密排列的 RGB。
    pub fn render_region(&self, full: [u32; 2], region: [u32; 4]) -> Result<RgbImage> {
        let [_, _, width, height] = region;
        Ok(RgbImage {
            width,
            height,
            data: self.render_pixels(full, region, false, true)?,
        })
    }
    /// 透明背景以 BGRA 写入，返回前统一转换为 RGBA。白底保持原有 RGB 路径。
    fn render_pixels(
        &self,
        full: [u32; 2],
        region: [u32; 4],
        transparent: bool,
        draw_forms: bool,
    ) -> Result<Vec<u8>> {
        self.render_with_transform(full, region, transparent, draw_forms, None)
    }
    /// 按视觉坐标中的精确点区间裁出一个带护边的条带，独立取整后的像素不会吞掉相邻切点。
    pub fn render_slice_strip(
        &self,
        size: [u32; 2],
        range: [f64; 2],
        page_height: f64,
        strip: [u32; 2],
    ) -> Result<Vec<u8>> {
        let [w, h] = size;
        let [a, b] = range;
        let [top, bottom] = strip;
        if !(a >= 0. && b > a && b <= page_height && page_height.is_finite())
            || top >= bottom
            || bottom > h
        {
            return Err(PdfError::Limit("invalid slice"));
        }
        let sy = h as f64 / (b - a);
        let matrix = [
            (w as f64 / self.geometry.width) as f32,
            0.,
            0.,
            (sy * page_height / self.geometry.height) as f32,
            0.,
            (-a * sy - top as f64) as f32,
        ];
        let dy = (-a * sy).round_ties_even() - top as f64;
        let full = (sy * page_height).round_ties_even();
        if matrix.iter().any(|x| !x.is_finite()) || dy < i32::MIN as f64 || full > i32::MAX as f64 {
            return Err(PdfError::Limit("invalid slice scale"));
        }
        self.render_with_transform(
            [w, h],
            [0, top, w, bottom - top],
            false,
            true,
            Some((matrix, dy as i32, full as i32)),
        )
    }
    /// 两种渲染方式共用有界位图、表单、清理和通道转换。
    fn render_with_transform(
        &self,
        full: [u32; 2],
        region: [u32; 4],
        transparent: bool,
        draw_forms: bool,
        transform: Option<([f32; 6], i32, i32)>,
    ) -> Result<Vec<u8>> {
        let channels = if transparent { 4 } else { 3 };
        let [width, height] = full;
        let [x, y, w, h] = region;
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|v| v > width)
            || y.checked_add(h).is_none_or(|v| v > height)
            || width > i32::MAX as u32
            || height > i32::MAX as u32
            || u64::from(w) * u64::from(h) > 128 * 1024 * 1024
        {
            return Err(PdfError::Limit("invalid bitmap bounds"));
        }
        let len = w as usize * h as usize * channels;
        let mut data = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| PdfError::Limit("bitmap allocation"))?;
        data.resize(len, if transparent { 0 } else { 255 });
        let rt = self.document.rt;
        let api = &rt.api;
        {
            let _lock = pdfium_guard()?;
            // SAFETY: BGR 或 BGRA 缓存由 Vec 持有，位图在读取或返回缓存前销毁。
            unsafe {
                let ptr = (api.FPDFBitmap_CreateEx)(
                    w as i32,
                    h as i32,
                    if transparent { 4 } else { 2 },
                    data.as_mut_ptr().cast(),
                    w as i32 * channels as i32,
                );
                if ptr.is_null() {
                    return Err(PdfError::Operation("create bitmap"));
                }
                let _bitmap = OwnedHandle {
                    ptr,
                    close: api.FPDFBitmap_Destroy,
                };
                let (form_y, form_h) = if let Some((matrix, y, h_full)) = transform {
                    let clip = [0., 0., w as f32, h as f32];
                    (api.FPDF_RenderPageBitmapWithMatrix)(
                        ptr,
                        self.handle.as_ptr(),
                        &matrix,
                        &clip,
                        1,
                    );
                    (y, h_full)
                } else {
                    (api.FPDF_RenderPageBitmap)(
                        ptr,
                        self.handle.as_ptr(),
                        -(x as i32),
                        -(y as i32),
                        width as i32,
                        height as i32,
                        0,
                        1,
                    );
                    (-(y as i32), height as i32)
                };
                if draw_forms && let Some(form) = &self.document.form {
                    (api.FPDF_FFLDraw)(
                        form.handle.as_ptr(),
                        ptr,
                        self.handle.as_ptr(),
                        -(x as i32),
                        form_y,
                        width as i32,
                        form_h,
                        0,
                        1,
                    );
                }
            }
            rt.font.check().map_err(PdfError::Font)?;
        }
        for pixel in data.chunks_exact_mut(channels) {
            pixel.swap(0, 2);
        }
        Ok(data)
    }
}

/// 限制渲染长边并修正浮点舍入，避免 PDFium 对尺寸向上取整后越过一个像素。
pub fn clamp_render_scale_to_max_edge(scale: f64, long_side: f64, max_edge: u32) -> f64 {
    if long_side <= 0. || max_edge == 0 || !long_side.is_finite() || !scale.is_finite() {
        return scale;
    }
    let edge = f64::from(max_edge);
    let mut scale = if long_side * scale > edge {
        edge / long_side
    } else {
        scale
    };
    while scale > 0. && (long_side * scale).ceil() > edge {
        scale = scale.next_down();
    }
    scale
}

/// 用最近偶数舍入到千分之一点，按源双精度值判定临界方向。
fn round_three(x: f64) -> f64 {
    let y = x * 1000.;
    if y.fract().abs() == 0.5 {
        return format!("{x:.3}").parse().unwrap_or(x);
    }
    y.round_ties_even() / 1000.
}
impl Api {
    /// 路径接口的 ABI 在运行库加载时统一核验，所有段和点只在页面锁范围内读取。
    fn path_getters(&self) -> [usize; 5] {
        [
            self.FPDFPath_CountSegments as usize,
            self.FPDFPath_GetPathSegment as usize,
            self.FPDFPathSegment_GetPoint as usize,
            self.FPDFPathSegment_GetType as usize,
            self.FPDFPathSegment_GetClose as usize,
        ]
    }
    /// 逐段验证每条裁剪路径有且只有矩形四角，不允许用曲线或斜向边推断遮挡。
    unsafe fn rectangular_clip(&self, obj: Handle) -> bool {
        unsafe {
            let clip = (self.FPDFPageObj_GetClipPath)(obj);
            if clip.is_null() {
                return true;
            }
            for p in 0..(self.FPDFClipPath_CountPaths)(clip) {
                let mut xs = vec![];
                let mut ys = vec![];
                let mut corners = vec![];
                let mut last = None;
                let mut first = None;
                for i in 0..(self.FPDFClipPath_CountPathSegments)(clip, p) {
                    let part = (self.FPDFClipPath_GetPathSegment)(clip, p, i);
                    let (mut x, mut y) = (0., 0.);
                    if part.is_null()
                        || !matches!((self.FPDFPathSegment_GetType)(part), 0 | 2)
                        || (self.FPDFPathSegment_GetPoint)(part, &mut x, &mut y) == 0
                    {
                        return false;
                    }
                    let (x, y) = (round_three(x.into()), round_three(y.into()));
                    if !xs.contains(&x) {
                        xs.push(x)
                    }
                    if !ys.contains(&y) {
                        ys.push(y)
                    }
                    if xs.len() > 2 || ys.len() > 2 || last.is_some_and(|(a, b)| a != x && b != y) {
                        return false;
                    }
                    if !corners.contains(&(x, y)) {
                        corners.push((x, y));
                    }
                    first.get_or_insert((x, y));
                    last = Some((x, y));
                }
                if corners.len() != 4
                    || last
                        .zip(first)
                        .is_none_or(|((x, y), (a, b))| a != x && b != y)
                {
                    return false;
                }
            }
            true
        }
    }
    /// 对已核验的不透明填充路径验证唯一闭合子路径，随后做矩阵变换与有效裁剪。
    unsafe fn opaque_rectangle(
        &self,
        (address, matrix, _, _, clip): crate::objects::Object,
        geo: PageGeometry,
    ) -> Option<[f64; 4]> {
        use docvortex_core::extraction::{apply_matrix, visual_point};
        if !unsafe { self.rectangular_clip(address as Handle) } {
            return None;
        }
        let subpaths =
            unsafe { crate::paths::read_subpaths(self.path_getters().into(), address) }.ok()?;
        let [path] = subpaths.as_slice() else {
            return None;
        };
        if !path.closed {
            return None;
        }
        let frame = geo.bbox.into();
        let points: Vec<_> = path
            .points
            .iter()
            .map(|&p| visual_point(apply_matrix(p, matrix), frame, geo.rotation))
            .collect();
        let lines: Vec<_> = path
            .lines
            .iter()
            .map(|&(a, b)| (points[a], points[b]))
            .collect();
        let rect = crate::path_evidence::filled_rectangle_bbox(&points, &lines, &round_three)?;
        crate::path_evidence::clipped_bbox(rect, clip, frame, geo.rotation).map(Into::into)
    }
}
impl PdfPage<'_> {
    /// 一次遍历产生原始绘图线与路径摘要，输出仅包含自有数值。
    pub fn path_evidence(
        &self,
        want_lines: bool,
        want_infos: bool,
        hypot: fn(f64, f64) -> f64,
    ) -> Result<crate::path_evidence::Evidence> {
        let _lock = pdfium_guard()?;
        let rt = self.document.rt;
        let api = &rt.api;
        let mut funcs = rt.objects.clone();
        funcs.extend(api.path_getters());
        funcs.extend([
            api.FPDFPath_GetDrawMode as usize,
            api.FPDFPageObj_GetStrokeColor as usize,
            api.FPDFPageObj_GetStrokeWidth as usize,
            api.FPDFPageObj_GetFillColor as usize,
        ]);
        // SAFETY: 原生库及页面在调用期间保活，20 个函数与批量接口顺序一致。
        let result = unsafe {
            crate::path_evidence::read_path_evidence_with_hypot(
                funcs,
                self.handle.as_ptr() as usize,
                self.geometry.bbox.into(),
                self.geometry.rotation,
                15,
                want_lines,
                want_infos,
                hypot,
                round_three,
            )?
        };
        rt.font.check().map_err(PdfError::Font)?;
        Ok(result)
    }
}
mod rewrite;
impl PdfPage<'_> {
    /// 批量读取纯填充文字的 RGBA；索引、句柄和绘制模式在同一个文字页作用域内验证。
    pub fn text_paint(&self, indices: &[usize]) -> Result<HashMap<usize, [u32; 4]>> {
        let api = &self.document.rt.api;
        self.with_text(|ptr, count| {
            let mut result = HashMap::new();
            for &i in indices {
                if i >= count || result.contains_key(&i) {
                    continue;
                }
                // SAFETY: 隶属于当前加锁文字页，按 CountChars 限制索引，四个输出仅在调用中可写。
                unsafe {
                    let object = (api.FPDFText_GetTextObject)(ptr, i as i32);
                    if object.is_null() || (api.FPDFTextObj_GetTextRenderMode)(object) != 0 {
                        continue;
                    }
                    let mut color = [0; 4];
                    let [r, g, b, a] = &mut color;
                    if (api.FPDFText_GetFillColor)(ptr, i as i32, r, g, b, a) != 0 {
                        result.insert(i, color);
                    }
                }
            }
            Ok(result)
        })
    }
}
