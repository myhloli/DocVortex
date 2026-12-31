//! 借用页面的只读对象。外部可见的编号只在本次遍历内有意义，不能伪造原生地址或在关页后使用。
use super::*;
use docvortex_core::extraction;
use sha2::{Digest, Sha256};

#[repr(C)]
#[derive(Default, Clone, Copy, Debug)]
pub struct ImageMetadata {
    pub width: u32,
    pub height: u32,
    pub horizontal_dpi: f32,
    pub vertical_dpi: f32,
    pub bits_per_pixel: u32,
    pub colorspace: i32,
    pub marked_content_id: i32,
}
#[derive(Clone, Debug)]
pub struct Bitmap {
    pub data: Vec<u8>,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub mode: &'static str,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Text,
    Path,
    Image,
    Shading,
    Form,
    Unknown,
}
/// 仅在有效矩阵存在时具有几何意义，空矩阵保留层级而不参加布局。
#[derive(Clone, Copy)]
pub struct PageNode<'p, 'd> {
    page: &'p PdfPage<'d>,
    ptr: Handle,
    kind: NodeKind,
    pub identity: usize,
    pub parent_id: Option<usize>,
    pub sibling_count: usize,
    pub valid: bool,
    pub matrix: Matrix,
    pub parent: Matrix,
    pub depth: usize,
    pub clip: Option<[f64; 4]>,
}
pub struct PathSegments {
    pub fill: i32,
    pub stroke: bool,
    pub width: f64,
    pub parts: Vec<crate::paths::Subpath>,
}
impl Api {
    /// 按父变换累积所有有效裁剪框，不完整的点不影响既有父裁剪。
    unsafe fn clip_bounds(
        &self,
        object: Handle,
        parent: Matrix,
        inherited: Option<[f64; 4]>,
    ) -> Option<[f64; 4]> {
        let mut bounds = inherited;
        unsafe {
            let clip = (self.FPDFPageObj_GetClipPath)(object);
            if clip.is_null() {
                return inherited;
            }
            for p in 0..(self.FPDFClipPath_CountPaths)(clip) {
                let points = (0..(self.FPDFClipPath_CountPathSegments)(clip, p)).filter_map(|i| {
                    let s = (self.FPDFClipPath_GetPathSegment)(clip, p, i);
                    let (mut x, mut y) = (0., 0.);
                    (!s.is_null() && (self.FPDFPathSegment_GetPoint)(s, &mut x, &mut y) != 0)
                        .then_some((f64::from(x), f64::from(y)))
                });
                bounds = extraction::clip_path(points, parent, bounds);
            }
        }
        bounds
    }
    /// 校验外来位图的实际格式和行距，释放前逐行复制有效像素，不读取行尾填充。
    unsafe fn copy_bitmap(&self, ptr: Handle, limit: usize) -> Option<Bitmap> {
        if ptr.is_null() {
            return None;
        }
        let _bitmap = OwnedHandle {
            ptr,
            close: self.FPDFBitmap_Destroy,
        };
        unsafe {
            let width = usize::try_from((self.FPDFBitmap_GetWidth)(ptr)).ok()?;
            let height = usize::try_from((self.FPDFBitmap_GetHeight)(ptr)).ok()?;
            if width == 0 || height == 0 || width.checked_mul(height)? > limit {
                return None;
            }
            let mode = match (self.FPDFBitmap_GetFormat)(ptr) {
                1 => "L",
                2 => "BGR",
                3 => "BGRX",
                4 => "BGRA",
                _ => return None,
            };
            let stride = width.checked_mul(mode.len())?;
            let src_stride = usize::try_from((self.FPDFBitmap_GetStride)(ptr)).ok()?;
            let buf = (self.FPDFBitmap_GetBuffer)(ptr).cast::<u8>();
            if buf.is_null()
                || src_stride < stride
                || src_stride.checked_mul(height)? > isize::MAX as usize
            {
                return None;
            }
            let mut data = Vec::new();
            data.try_reserve_exact(stride * height).ok()?;
            for y in 0..height {
                data.extend_from_slice(std::slice::from_raw_parts(buf.add(src_stride * y), stride))
            }
            Some(Bitmap {
                data,
                width,
                height,
                stride,
                mode,
            })
        }
    }
}
struct Tree<'p, 'd> {
    page: &'p PdfPage<'d>,
    ids: HashMap<usize, usize>,
    nodes: Vec<PageNode<'p, 'd>>,
    depth_limit: usize,
    container_limit: usize,
}
impl Tree<'_, '_> {
    /// 深度优先，Form 自身和内容都计入绘制顺序。父级序号始终小于子级。
    unsafe fn walk(
        &mut self,
        container: Handle,
        owner: Option<usize>,
        depth: usize,
    ) -> Result<i32> {
        if depth >= self.depth_limit {
            return Ok(0);
        }
        let api = &self.page.document.rt.api;
        let (parent, clip) = owner.map_or(([1., 0., 0., 1., 0., 0.], None), |i| {
            (self.nodes[i].matrix, self.nodes[i].clip)
        });
        unsafe {
            let count = if owner.is_some() {
                (api.FPDFFormObj_CountObjects)(container)
            } else {
                (api.FPDFPage_CountObjects)(container)
            };
            for i in 0..count.min(self.container_limit.min(i32::MAX as usize) as i32) {
                if self.nodes.len() >= 4_000_000 {
                    return Err(PdfError::Limit("page objects"));
                }
                let ptr = if owner.is_some() {
                    (api.FPDFFormObj_GetObject)(container, i as _)
                } else {
                    (api.FPDFPage_GetObject)(container, i)
                };
                let mut raw = [0f32; 6];
                let valid = !ptr.is_null() && (api.FPDFPageObj_GetMatrix)(ptr, &mut raw) != 0;
                let mut effective = clip;
                // Shading 没有通用对象矩阵，读取类型与裁剪仍有效。
                let kind = if !ptr.is_null() {
                    effective = api.clip_bounds(ptr, parent, clip);
                    match (api.FPDFPageObj_GetType)(ptr) {
                        1 => NodeKind::Text,
                        2 => NodeKind::Path,
                        3 => NodeKind::Image,
                        4 => NodeKind::Shading,
                        5 if valid => NodeKind::Form,
                        _ => NodeKind::Unknown,
                    }
                } else {
                    NodeKind::Unknown
                };
                let matrix = extraction::multiply(raw.map(f64::from), parent);
                let index = self.nodes.len();
                let identity = *self.ids.entry(ptr as usize).or_insert(index);
                self.nodes.push(PageNode {
                    page: self.page,
                    ptr,
                    kind,
                    identity,
                    parent_id: owner,
                    sibling_count: count as usize,
                    valid,
                    matrix,
                    parent,
                    depth,
                    clip: effective,
                });
                if kind == NodeKind::Form {
                    self.walk(ptr, Some(index), depth + 1)?;
                }
            }
            Ok(count)
        }
    }
}
impl<'d> PdfPage<'d> {
    /// 保留父级的页面对象树。调用方只能在页面借用期内继续查询图像或路径数据。
    pub fn page_nodes(&self, max_depth: usize) -> Result<Vec<PageNode<'_, 'd>>> {
        let _lock = pdfium_guard()?;
        if max_depth > 64 {
            return Err(PdfError::Limit("form depth"));
        }
        let mut tree = Tree {
            page: self,
            nodes: vec![],
            ids: HashMap::new(),
            depth_limit: max_depth,
            container_limit: usize::MAX,
        };
        // SAFETY: 根页面归当前文档拥有，子对象借用严格嵌套，遍历深度有界。
        unsafe {
            tree.walk(self.handle.as_ptr(), None, 0)?;
        }
        self.document.rt.font.check().map_err(PdfError::Font)?;
        Ok(tree.nodes)
    }
    /// 只遍历某种叶子，跳过不匹配对象的裁剪计算。
    pub fn image_nodes(&self, max_depth: usize) -> Result<Vec<PageNode<'_, 'd>>> {
        let _lock = pdfium_guard()?;
        // SAFETY: 只选取当前页的 Image，引用在页面关闭前有效。
        let items = unsafe {
            crate::objects::read_objects(
                self.document.rt.objects.clone(),
                self.handle.as_ptr() as usize,
                3,
                max_depth,
            )?
        };
        let mut ids = HashMap::new();
        let nodes = items
            .into_iter()
            .enumerate()
            .map(|(i, (ptr, matrix, parent, depth, clip))| PageNode {
                page: self,
                ptr: ptr as Handle,
                kind: NodeKind::Image,
                identity: *ids.entry(ptr).or_insert(i),
                parent_id: None,
                sibling_count: 0,
                valid: true,
                matrix,
                parent,
                depth,
                clip,
            })
            .collect();
        self.document.rt.font.check().map_err(PdfError::Font)?;
        Ok(nodes)
    }
    /// 同一次页面遍历内将文字对象编号投影到每个原始字符；生成的换行没有对象。
    pub fn char_node_ids(&self, nodes: &[PageNode<'_, '_>]) -> Result<Vec<Option<usize>>> {
        let ids = nodes
            .iter()
            .filter(|n| std::ptr::eq(n.page, self) && n.kind == NodeKind::Text)
            .map(|n| (n.ptr as usize, n.identity))
            .collect();
        self.with_text(|ptr, count| {
            // SAFETY: 只有同一页面创建的文字对象可用于反查。
            Ok(unsafe {
                crate::read_char_form_owners(self.document.rt.chars[7], ptr as usize, count, ids)?
            })
        })
    }
}
impl PageNode<'_, '_> {
    /// 对象类型来自 PDFium，不能由外部调用方修改。
    pub fn kind(&self) -> NodeKind {
        self.kind
    }
    /// 返回父坐标系中的原始边界。
    pub fn bounds(&self) -> Option<[f64; 4]> {
        let _lock = pdfium_guard().ok()?;
        let (mut x, mut y, mut r, mut b) = (0., 0., 0., 0.);
        // SAFETY: 借用页面有效，四个函数输出槽保持独立。
        (!self.ptr.is_null()
            && unsafe {
                (self.page.document.rt.api.FPDFPageObj_GetBounds)(
                    self.ptr, &mut x, &mut y, &mut r, &mut b,
                )
            } != 0)
            .then(|| [x, y, r, b].map(f64::from))
    }
    /// 仅在图像对象上读取完整元数据。
    pub fn metadata(&self) -> Option<ImageMetadata> {
        if self.kind != NodeKind::Image {
            return None;
        }
        let _lock = pdfium_guard().ok()?;
        let mut value = ImageMetadata::default();
        // SAFETY: 类型与关联页面在构造时核验，元数据为公开 C 布局。
        (unsafe {
            (self.page.document.rt.api.FPDFImageObj_GetImageMetadata)(
                self.ptr,
                self.page.handle.as_ptr(),
                &mut value,
            )
        } != 0)
            .then_some(value)
    }
    /// 不展开图像流，直接获取源像素尺寸。
    pub fn pixel_size(&self) -> Option<[u32; 2]> {
        if self.kind != NodeKind::Image {
            return None;
        }
        let _lock = pdfium_guard().ok()?;
        let (mut x, mut y) = (0, 0);
        // SAFETY: 当前页的有效图像，两项输出由栈持有。
        (unsafe {
            (self.page.document.rt.api.FPDFImageObj_GetImagePixelSize)(self.ptr, &mut x, &mut y)
        } != 0)
            .then_some([x, y])
    }
    /// 在指定预算内读取原始压缩流，指纹包含尺寸，防止等长流误合并。
    pub fn fingerprint(&self, limit: usize) -> Option<String> {
        let _lock = pdfium_guard().ok()?;
        let meta = self.metadata()?;
        if meta.width == 0 || meta.height == 0 {
            return None;
        }
        let read = self.page.document.rt.api.FPDFImageObj_GetImageDataRaw;
        // SAFETY: 先询问所需字节数，读入完整分配的写缓冲，使用实际长度。
        unsafe {
            let len = read(self.ptr, std::ptr::null_mut(), 0) as usize;
            if len == 0 || len > limit {
                return None;
            }
            let mut data = vec![0u8; len];
            let actual = read(self.ptr, data.as_mut_ptr().cast(), len as _) as usize;
            if actual == 0 || actual > len {
                return None;
            }
            let mut hash = Sha256::new();
            hash.update(format!("{}:{}:", meta.width, meta.height));
            hash.update(&data[..actual]);
            Some(hex::encode(hash.finalize()))
        }
    }
    /// 取原始位图或隔离渲染后的透明位图，并将数据复制到独立缓冲。
    pub fn bitmap(&self, rendered: bool, limit: usize) -> Option<Bitmap> {
        if self.kind != NodeKind::Image {
            return None;
        }
        let _lock = pdfium_guard().ok()?;
        let api = &self.page.document.rt.api;
        // SAFETY: 仅传入相互匹配的文档、页面和对象。所有位图由 copy_bitmap 关闭。
        unsafe {
            let handle = if rendered {
                (api.FPDFImageObj_GetRenderedBitmap)(
                    self.page.document.handle.as_ptr(),
                    self.page.handle.as_ptr(),
                    self.ptr,
                )
            } else {
                (api.FPDFImageObj_GetBitmap)(self.ptr)
            };
            api.copy_bitmap(handle, limit)
        }
    }
    /// 按当前图形状态取路径段、填充和描边，不保留段地址。
    pub fn path(&self) -> Option<PathSegments> {
        if self.kind != NodeKind::Path {
            return None;
        }
        let _lock = pdfium_guard().ok()?;
        let api = &self.page.document.rt.api;
        let (mut fill, mut stroke, mut width) = (0, 0, 0.);
        // SAFETY: 只读当前路径，函数表与路径对象属于同库。
        unsafe {
            if (api.FPDFPath_GetDrawMode)(self.ptr, &mut fill, &mut stroke) == 0
                || (api.FPDFPageObj_GetStrokeWidth)(self.ptr, &mut width) == 0
            {
                return None;
            }
            let parts =
                crate::paths::read_subpaths(api.path_getters().into(), self.ptr as usize).ok()?;
            Some(PathSegments {
                fill,
                stroke: stroke != 0,
                width: width.into(),
                parts,
            })
        }
    }
    /// 当前对象是否参与绘制，读取失败时不作为遮挡证据。
    pub fn active(&self) -> bool {
        let Ok(_lock) = pdfium_guard() else {
            return false;
        };
        let mut active = 0;
        // SAFETY: 句柄由页面所有，空对象提前跳过。
        !self.ptr.is_null()
            && unsafe { (self.page.document.rt.api.FPDFPageObj_GetIsActive)(self.ptr, &mut active) }
                != 0
            && active != 0
    }
    /// 不能确认不透明时按有透明度处理。
    pub fn has_transparency(&self) -> bool {
        let Ok(_lock) = pdfium_guard() else {
            return true;
        };
        // SAFETY: 句柄由页面所有，空对象提前跳过。
        self.ptr.is_null()
            || unsafe { (self.page.document.rt.api.FPDFPageObj_HasTransparency)(self.ptr) } != 0
    }
}
impl PageNode<'_, '_> {
    /// 标记内容序号小于零表示不属于标记内容，查询失败与此区分。
    pub fn marked_content_id(&self) -> Option<i32> {
        let _lock = pdfium_guard().ok()?;
        if self.ptr.is_null() {
            return None;
        }
        // SAFETY: 只查询本次页面遍历得到的原生对象。
        Some(unsafe { (self.page.document.rt.api.FPDFPageObj_GetMarkedContentID)(self.ptr) })
    }
}
struct Hidden<'a> {
    api: &'a Api,
    handles: Vec<Handle>,
}
impl Hidden<'_> {
    /// 无论中途有无失败都尝试恢复每个主动隐藏的对象，不能影响原本就不参与绘制的对象。
    fn restore(&mut self) -> bool {
        let mut ok = true;
        for ptr in self.handles.drain(..) {
            // SAFETY: 仅在同步绘制期间使用，页面仍存活且仍持有全局锁。
            ok &= unsafe { (self.api.FPDFPageObj_SetIsActive)(ptr, 1) } != 0;
        }
        ok
    }
}
impl Drop for Hidden<'_> {
    /// 发生提前退出或展开时仍复位绘制状态。
    fn drop(&mut self) {
        self.restore();
    }
}
impl PdfPage<'_> {
    /// 仅在持锁的单次渲染中隐藏本页选定绘图，返回像素之前恢复，不写 PDF 对象流。
    pub fn render_isolated(
        &self,
        full: [u32; 2],
        region: [u32; 4],
        transparent: bool,
        objects: &[&PageNode<'_, '_>],
    ) -> Result<Vec<u8>> {
        self.with_hidden(objects, || {
            self.render_pixels(full, region, transparent, true)
        })
    }
    /// 按隔离后实际可见的页面内容决定放大比例；读完像素再统一恢复可见性。
    pub fn render_isolated_scaled(
        &self,
        objects: &[&PageNode<'_, '_>],
        scale: impl FnOnce() -> f64,
    ) -> Result<RgbImage> {
        self.with_hidden(objects, || self.render(scale()))
    }
    /// 在同一 PDFium 可重入锁中完成对象隐藏、读取与复位。
    fn with_hidden<T>(
        &self,
        objects: &[&PageNode<'_, '_>],
        render: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let _lock = pdfium_guard()?;
        let api = &self.document.rt.api;
        let mut hidden = Hidden {
            api,
            handles: Vec::with_capacity(objects.len()),
        };
        let result = (|| {
            for n in objects {
                if !std::ptr::eq(n.page, self) || n.ptr.is_null() {
                    return Err(PdfError::Operation("foreign page object"));
                }
                let mut active = 0;
                // SAFETY: 页面身份已核验，所有状态变更在同一把锁下完成。
                unsafe {
                    if (api.FPDFPageObj_GetIsActive)(n.ptr, &mut active) == 0 {
                        return Err(PdfError::Operation("Cannot inspect PDF object activity"));
                    }
                    if active == 0 {
                        continue;
                    }
                    if (api.FPDFPageObj_SetIsActive)(n.ptr, 0) == 0 {
                        return Err(PdfError::Operation("Cannot isolate PDF graphic members"));
                    }
                }
                hidden.handles.push(n.ptr);
            }
            render()
        })();
        if !hidden.restore() {
            return Err(PdfError::Operation("Cannot restore PDF object activity"));
        }
        result
    }
}
impl<'d> PdfPage<'d> {
    /// 仅在当前容器内取有限个对象，另返回完整计数，让放大决策能严格遵守访问预算。
    pub fn children<'p>(
        &'p self,
        form: Option<&PageNode<'p, 'd>>,
        limit: usize,
    ) -> Result<(usize, Vec<PageNode<'p, 'd>>)> {
        let _lock = pdfium_guard()?;
        let mut tree = Tree {
            page: self,
            nodes: vec![],
            ids: HashMap::new(),
            depth_limit: 1,
            container_limit: limit,
        };
        let (ptr, owner) = if let Some(f) = form {
            if f.kind() != NodeKind::Form || !std::ptr::eq(self, f.page) {
                return Err(PdfError::Operation("foreign form"));
            }
            tree.nodes.push(*f);
            (f.ptr, Some(0))
        } else {
            (self.handle.as_ptr(), None)
        };
        // SAFETY: 只遍历当前页或其只读 Form，不跨越当前页面的借用范围。
        let count = unsafe { tree.walk(ptr, owner, 0)? };
        if count < 0 {
            return Err(PdfError::Operation("count page objects"));
        }
        if let Some(f) = form {
            tree.nodes.remove(0);
            for node in &mut tree.nodes {
                node.depth = f.depth + 1;
                node.parent_id = None;
            }
        }
        Ok((count as usize, tree.nodes))
    }
}
impl PageNode<'_, '_> {
    /// 仅读取本对象的矩阵，不乘父矩阵。
    pub fn local_matrix(&self) -> Option<Matrix> {
        let _lock = pdfium_guard().ok()?;
        let mut matrix = [0f32; 6];
        // SAFETY: 指针为当前借用页面的节点，矩阵有六个连续单精度元素。
        (!self.ptr.is_null()
            && unsafe { (self.page.document.rt.api.FPDFPageObj_GetMatrix)(self.ptr, &mut matrix) }
                != 0)
            .then(|| matrix.map(f64::from))
    }
    /// 判断对象自身是否存在至少一层裁剪，包含退化的空路径。
    pub fn has_clip(&self) -> bool {
        let Ok(_lock) = pdfium_guard() else {
            return true;
        };
        if self.ptr.is_null() {
            return true;
        }
        let api = &self.page.document.rt.api;
        // SAFETY: 裁剪路径仅在锁内即时访问。
        unsafe {
            let clip = (api.FPDFPageObj_GetClipPath)(self.ptr);
            !clip.is_null() && (api.FPDFClipPath_CountPaths)(clip) > 0
        }
    }
    /// 只在文字节点上读取绘制模式。
    pub fn text_mode(&self) -> Option<i32> {
        let _lock = pdfium_guard().ok()?;
        // SAFETY: kind 仅在构造时写入。
        (self.kind == NodeKind::Text)
            .then(|| unsafe { (self.page.document.rt.api.FPDFTextObj_GetTextRenderMode)(self.ptr) })
    }
    /// 返回路径是否有绘制动作和段数，保持放大探测无需解码全部子路径。
    pub fn path_mode(&self) -> Option<(bool, i32)> {
        let _lock = pdfium_guard().ok()?;
        if self.kind != NodeKind::Path {
            return None;
        }
        let api = &self.page.document.rt.api;
        let (mut fill, mut stroke) = (0, 0);
        // SAFETY: 只读取核验为路径的节点，输出参数独立。
        unsafe {
            if (api.FPDFPath_GetDrawMode)(self.ptr, &mut fill, &mut stroke) == 0 {
                return None;
            }
            Some((
                fill != 0 || stroke != 0,
                (api.FPDFPath_CountSegments)(self.ptr),
            ))
        }
    }
}
impl PdfPage<'_> {
    /// 在页锁下批量复制同一页面的内容标记，返回值只含自有字节和顺序号。
    pub fn marked_content(
        &self,
        nodes: &[PageNode<'_, '_>],
    ) -> Result<crate::marked_content::MarkedContent> {
        let _guard = pdfium_guard()?;
        if nodes
            .iter()
            .any(|n| !std::ptr::eq(n.page, self) || n.ptr.is_null())
        {
            return Err(PdfError::Operation("Invalid marked content object"));
        }
        let pointers = nodes.iter().map(|n| n.ptr as usize).collect();
        // SAFETY: 运行时按固定 ABI 顺序加载，节点由当前页持有，在调用返回前页面和进程锁均有效。
        Ok(unsafe { crate::marked_content::read(self.document.rt.marks.clone(), pointers)? })
    }
}
