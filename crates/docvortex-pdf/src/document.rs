//! 文档拥有字节、页级计数和几何缓存。页面只借用文档，不能在关闭后继续访问原生资源。
use super::*;
use docvortex_pagination::{ImagePaginationOptions, image_to_pdf_at_dpi, prepare_image_pdf};
use std::{cell::OnceCell, collections::BTreeMap, ops::Deref, path::Path};

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PdfOptions {
    pub render_scale: f64,
    pub render_max_edge: u32,
}
impl Default for PdfOptions {
    /// 默认按 200 DPI 渲染，长边限制为 3500 像素。
    fn default() -> Self {
        Self {
            render_scale: DEFAULT_RENDER_SCALE,
            render_max_edge: DEFAULT_RENDER_MAX_EDGE,
        }
    }
}

pub struct PdfDocument {
    pub(crate) inner: raw::PdfDocument,
    pub options: PdfOptions,
    pages: Vec<PageCache>,
    pub(crate) session: OnceCell<PdfRenderSession>,
    pub(crate) classification: OnceCell<&'static str>,
    reader: OnceCell<Option<unicode::ObjectReader>>,
    pub(crate) owner: Arc<()>,
}
#[derive(Default)]
struct PageCache {
    snapshots: [std::cell::RefCell<std::sync::Weak<PdfPageSnapshot>>; 2],
    text: [std::cell::RefCell<std::sync::Weak<text::native::TextLayer>>; 2],
    uncertain: std::cell::Cell<bool>,
    replacements: OnceCell<unicode::Replacements>,
    geometry: OnceCell<PageGeometry>,
    count: OnceCell<usize>,
}
pub struct PdfPage<'a> {
    pub(crate) doc: &'a PdfDocument,
    pub(crate) inner: raw::PdfPage<'a>,
}
impl<'a> Deref for PdfPage<'a> {
    type Target = raw::PdfPage<'a>;
    /// 保留对安全原生页方法和实际渲染几何的只读访问。
    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}
impl PdfDocument {
    /// 共享只读对象树，避免按页重复解压文档。
    pub(crate) fn reader(&self) -> Option<&unicode::ObjectReader> {
        self.reader
            .get_or_init(|| unicode::ObjectReader::new(self.bytes()))
            .as_ref()
    }

    /// 从内存打开完整原件；原生层持有不可变源，避免宿主缓冲生命周期问题。
    pub fn open(data: impl Into<Arc<[u8]>>) -> PdfResult<Self> {
        Self::open_with_options(data, PdfOptions::default())
    }
    /// 设置文档的默认预览参数，按页缓存只读计数和实际坐标。
    pub fn open_with_options(data: impl Into<Arc<[u8]>>, options: PdfOptions) -> PdfResult<Self> {
        Self::open_internal(data.into(), options, true)
    }
    /// 单独光栅化时按原始批量入口禁用表单初始化，文档分析则启用。
    pub(crate) fn open_internal(
        data: Arc<[u8]>,
        options: PdfOptions,
        forms: bool,
    ) -> PdfResult<Self> {
        let inner = raw::PdfDocument::open_with_forms(data, forms)?;
        let pages = (0..inner.page_count())
            .map(|_| PageCache::default())
            .collect();
        Ok(Self {
            inner,
            options,
            pages,
            session: OnceCell::new(),
            classification: OnceCell::new(),
            reader: OnceCell::new(),
            owner: Arc::new(()),
        })
    }
    /// 打开文件后不持有文件描述符，按源字节维护独立的 PDFium 文档。
    pub fn from_path(path: impl AsRef<Path>) -> Result<Self> {
        let data = std::fs::read(path)
            .map_err(|e| DocumentError::new("open_failed", e.to_string(), None))?;
        Self::open(data).map_err(read_error)
    }
    /// 显式提供分页配置时按它的 DPI 确定物理页长宽，预览参数只控制后续渲染。
    pub fn from_image(data: &[u8], pagination: Option<ImagePaginationOptions>) -> Result<Self> {
        Self::from_image_with_options(data, PdfOptions::default(), pagination)
    }
    /// 保留自定义的旧式单页渲染分辨率和全新的自动分页两种调用方式。
    pub fn from_image_with_options(
        data: &[u8],
        options: PdfOptions,
        pagination: Option<ImagePaginationOptions>,
    ) -> Result<Self> {
        let pdf = if pagination.is_none() {
            image_to_pdf_at_dpi(data, options.render_scale * POINTS_PER_INCH)?
        } else {
            prepare_image_pdf(data, pagination)?.pdf_bytes
        };
        Self::open_with_options(pdf, options).map_err(read_error)
    }
    /// 显式消费文档，也可以依靠作用域结束时的 RAII 释放。
    pub fn close(self) {
        drop(self)
    }
    /// 原始或衍生 PDF 的不可变文件内容。
    pub fn bytes(&self) -> &[u8] {
        self.inner.bytes()
    }
    /// 物理页数，包含仅含图像或空白的页。
    pub fn page_count(&self) -> usize {
        self.inner.page_count()
    }
    /// 获取单项 Info，区分字段为空和读取失败。
    pub fn metadata_field(&self, key: &str) -> PdfResult<Option<String>> {
        self.inner.metadata(key)
    }
    /// 原版字典固定八个键，缺失值补空字符串。
    pub fn metadata(&self) -> PdfResult<BTreeMap<&'static str, String>> {
        [
            "Title",
            "Author",
            "Subject",
            "Keywords",
            "Creator",
            "Producer",
            "CreationDate",
            "ModDate",
        ]
        .into_iter()
        .map(|k| Ok((k, self.metadata_field(k)?.unwrap_or_default())))
        .collect()
    }
    /// 获取零基页号的句柄，同时记住该页的有效视图几何。
    pub fn page(&self, index: usize) -> PdfResult<PdfPage<'_>> {
        let inner = self.inner.page(index)?;
        self.pages[index].geometry.get_or_init(|| inner.geometry);
        Ok(PdfPage { doc: self, inner })
    }
    /// 重复问询页框时不再打开底层页面。
    pub fn page_geometry(&self, index: usize) -> PdfResult<PageGeometry> {
        let cache = self.pages.get(index).ok_or(PdfError::Page(index))?;
        match cache.geometry.get() {
            Some(g) => Ok(*g),
            None => Ok(self.page(index)?.geometry),
        }
    }
    /// 按原始边界框和旋转返回视觉方向的实际宽高。
    pub fn page_size(&self, index: usize) -> PdfResult<Size> {
        Ok(visual_size(self.page_geometry(index)?))
    }
    /// 页面旋转为标准顺时针角度。
    pub fn page_rotation(&self, index: usize) -> PdfResult<i32> {
        Ok(self.page_geometry(index)?.rotation)
    }
    /// 与底层原始文字页一致的字符数，去重和过滤不改变这个值。
    pub fn page_char_count(&self, index: usize) -> PdfResult<usize> {
        let cache = self.pages.get(index).ok_or(PdfError::Page(index))?;
        if let Some(n) = cache.count.get() {
            return Ok(*n);
        }
        self.page(index)?.get_char_count()
    }
}
/// PDFium 画布尺寸可能有单精度舍入，视觉几何采用原始页框的差值。
pub(crate) fn visual_size(g: PageGeometry) -> Size {
    let (l, b, r, t) = g.bbox;
    let mut size = [(r - l).abs(), (t - b).abs()];
    if matches!(g.rotation, 90 | 270) {
        size.reverse()
    }
    size
}
impl PdfPage<'_> {
    /// 页面存在覆盖候选且有混合绘制歧义时，在可见文字读取之后返回真。
    pub fn text_visibility_uncertain(&self) -> bool {
        self.doc.pages[self.index].uncertain.get()
    }
    /// 当前页面的视觉宽高。
    pub fn size(&self) -> Size {
        visual_size(self.geometry)
    }
    /// 当前页面声明的旋转角度。
    pub fn rotation(&self) -> i32 {
        self.geometry.rotation
    }
    /// 计数先访问页级缓存，首次读取不分配字符列表。
    pub fn get_char_count(&self) -> PdfResult<usize> {
        let slot = &self.doc.pages[self.index].count;
        if let Some(v) = slot.get() {
            return Ok(*v);
        }
        let n = self.inner.char_count()?;
        Ok(*slot.get_or_init(|| n))
    }
    /// 复用已解码快照的原始计数。
    pub(crate) fn remember_count(&self, n: usize) {
        self.doc.pages[self.index].count.get_or_init(|| n);
    }
}

/// 自有文字快照可以在页面和文档关闭后继续使用，只缓存不可变原生值。
#[derive(Clone)]
pub struct PdfTextSnapshot {
    pub(crate) layer: Arc<text::native::TextLayer>,
}
impl PdfTextSnapshot {
    /// 返回原始字符数，不随可见性过滤而变化。
    pub fn raw_char_count(&self) -> usize {
        self.layer.count
    }
    /// 保留仍对应单个原始值的映射错误索引。
    pub fn unicode_map_error_indices(&self) -> &std::collections::BTreeSet<usize> {
        &self.layer.unicode
    }
    /// 获取可独立修改的扩展视觉几何。
    pub fn text_geometry(&self) -> PdfPageTextGeometry {
        self.layer.geometry()
    }
}
impl PdfPage<'_> {
    /// 同一页仅在调用方持有快照时复用已解码的文字；原生文字页始终在此次读取结束时销毁。
    pub fn get_text_snapshot(&self, visible_only: bool) -> Result<PdfTextSnapshot> {
        let slot = &self.doc.pages[self.index].text[visible_only as usize];
        if let Some(layer) = slot.borrow().upgrade() {
            return Ok(PdfTextSnapshot { layer });
        }
        let layer = Arc::new(self.read_text(true, visible_only)?);
        *slot.borrow_mut() = Arc::downgrade(&layer);
        Ok(PdfTextSnapshot { layer })
    }
    /// 获取原始 PDFium 记录并完成坐标、来源和重复字形的转换。
    fn read_text(&self, extended: bool, visible_only: bool) -> Result<text::native::TextLayer> {
        let mut raw = self
            .inner
            .text_snapshot_options(extended, visible_only)
            .map_err(read_error)?;
        self.remember_count(raw.records.len());
        let changes = self.doc.pages[self.index]
            .replacements
            .get_or_init(|| unicode::recover(self, &raw, extended));
        for (&i, &code) in changes {
            if let Some(r) = raw.records.get_mut(i) {
                r.0 = code
            }
        }
        if raw.has_covered_objects {
            if self.doc.reader().is_some_and(|r| r.safe_paint(self.index)) {
                for id in &raw.covered {
                    if let Some(v) = raw.visibility.get_mut(id) {
                        v.0 = false
                    }
                }
            } else {
                self.doc.pages[self.index].uncertain.set(true)
            }
        }
        text::native::build(raw, self.geometry, extended, visible_only)
    }
    /// 仅过滤透明、不可见模式与裁剪，不应用后绘遮挡和文档级 Unicode 替换，供空页诊断复核。
    pub fn count_unoccluded_drawn_chars(&self) -> Result<usize> {
        let raw = self
            .inner
            .text_snapshot_options(true, true)
            .map_err(read_error)?;
        let layer = text::native::build(raw, self.geometry, true, true)?;
        Ok(layer
            .chars(false)
            .iter()
            .filter(|c| {
                c.text
                    .chars()
                    .any(|ch| !docvortex_common::unicode::is_space(ch))
            })
            .count())
    }
    /// 基础字符默认不带松紧框；可见性判定仍须使用紧框。
    pub fn get_chars(&self, visible_only: bool) -> Result<Vec<Char>> {
        if visible_only {
            Ok(self.get_text_snapshot(true)?.layer.chars(false))
        } else {
            Ok(self.read_text(false, false)?.chars(false))
        }
    }
    /// 读取三套视觉坐标和按原始索引追踪的字形。
    pub fn get_chars_with_geometry(&self, visible_only: bool) -> Result<PdfPageTextGeometry> {
        Ok(self.get_text_snapshot(visible_only)?.text_geometry())
    }
}
impl PdfDocument {
    /// 读取原生字符形状，调用方可以显式排除不可见文字。
    pub fn get_page_chars(&self, index: usize, visible_only: bool) -> Result<Vec<Char>> {
        self.page(index)
            .map_err(read_error)?
            .get_chars(visible_only)
    }
    /// 读取包含墨迹框及原点的完整页证据。
    pub fn get_page_chars_with_geometry(
        &self,
        index: usize,
        visible_only: bool,
    ) -> Result<PdfPageTextGeometry> {
        self.page(index)
            .map_err(read_error)?
            .get_chars_with_geometry(visible_only)
    }
}

/// 脱离页面和文档后仍可重用的证据；持有自有数据和文档身份，不持有原始页或文件缓冲。
pub struct PdfPageSnapshot {
    pub page_index: usize,
    pub page_size: Size,
    pub rotation: i32,
    owner: Arc<()>,
    pub text: PdfTextSnapshot,
    vectors: PdfPageVectorGeometry,
    links: Vec<PdfLinkAnnotation>,
}
impl PdfPageSnapshot {
    /// 仅接受同一文档相同页号，另一份相同字节的文档也不能共享身份。
    pub fn validate_page(&self, page: &PdfPage<'_>) -> Result<()> {
        if Arc::ptr_eq(&self.owner, &page.doc.owner) && page.index == self.page_index {
            Ok(())
        } else {
            Err(invalid("snapshot belongs to a different PDF page"))
        }
    }
    /// 返回仍对应映射错误的原始字符索引。
    pub fn unicode_map_error_indices(&self) -> &std::collections::BTreeSet<usize> {
        self.text.unicode_map_error_indices()
    }
    /// 每次物化使用独立字符、来源和坐标。
    pub fn text_geometry(&self) -> PdfPageTextGeometry {
        self.text.text_geometry()
    }
    /// 直接复用快照的文字层聚合基础行。
    pub fn get_lines(
        &self,
        superscript_height_threshold: f64,
        line_distance_threshold: f64,
    ) -> Result<Vec<Line>> {
        self.text
            .get_lines(superscript_height_threshold, line_distance_threshold)
    }
    /// 对矢量证据提供只读借用，可显式克隆获得自有可变副本。
    pub fn vector_geometry(&self) -> &PdfPageVectorGeometry {
        &self.vectors
    }
    /// URI 和区域均脱离原生句柄，返回不可变切片。
    pub fn link_annotations(&self) -> &[PdfLinkAnnotation] {
        &self.links
    }
}
impl PdfPage<'_> {
    /// 相同可见性模式共享独立快照，不用文档缓存延长快照寿命。
    pub fn get_snapshot(&self, visible_only: bool) -> Result<Arc<PdfPageSnapshot>> {
        let slot = &self.doc.pages[self.index].snapshots[visible_only as usize];
        if let Some(value) = slot.borrow().upgrade() {
            return Ok(value);
        }
        let snapshot = Arc::new(PdfPageSnapshot {
            page_index: self.index,
            page_size: self.size(),
            rotation: self.rotation(),
            owner: self.doc.owner.clone(),
            text: self.get_text_snapshot(visible_only)?,
            vectors: self.get_vector_geometry()?,
            links: self.get_link_annotations()?,
        });
        *slot.borrow_mut() = Arc::downgrade(&snapshot);
        Ok(snapshot)
    }
}
impl PdfDocument {
    /// 优先获取仍存活的快照，不因重读已缓存页而再次打开原生页面。
    pub fn get_page_snapshot(
        &self,
        index: usize,
        visible_only: bool,
    ) -> Result<Arc<PdfPageSnapshot>> {
        if let Some(cache) = self.pages.get(index)
            && let Some(value) = cache.snapshots[visible_only as usize].borrow().upgrade()
        {
            return Ok(value);
        }
        self.page(index)
            .map_err(read_error)?
            .get_snapshot(visible_only)
    }
}
