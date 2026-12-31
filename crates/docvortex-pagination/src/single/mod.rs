//! PDF 单图提取只接受能用一个图像替代且不会改变显示语义的页面。
use super::*;
use docvortex_image::ImageArray;
use lopdf::{Dictionary, Document, LoadOptions, Object, ObjectId, Stream};
use std::borrow::Cow;
mod drawing;
mod samples;
const MAX_FILE: usize = 256 * 1024 * 1024;
const MALFORMED: &str = "Malformed single-image PDF input";
type Checked<T> = std::result::Result<T, Refusal>;
pub(super) enum Refusal {
    Skip(&'static str),
    Fail(DocumentError),
}
use Refusal::{Fail, Skip};
impl From<DocumentError> for Refusal {
    /// 把格式或预算错误保留为硬失败。
    fn from(e: DocumentError) -> Self {
        Fail(e)
    }
}
impl From<lopdf::Error> for Refusal {
    /// 读取器无法解析间接对象时要与正常的不适用分开。
    fn from(_: lopdf::Error) -> Self {
        Fail(invalid(MALFORMED))
    }
}
/// 调用方需要时可同时检查间接对象与直接字典对象。
fn entry<'a>(doc: &'a Document, d: &'a Dictionary, k: &[u8]) -> Option<&'a Object> {
    d.get_deref(k, doc).ok()
}
/// 匹配 PDF 字典里的名称，区分字符串与名称。
fn name(obj: Option<&Object>) -> Option<&[u8]> {
    obj.and_then(|o| o.as_name().ok())
}
/// 查找从上级页树继承的四项标准资源，限制错误的循环引用。
pub(crate) fn inherited<'a>(
    doc: &'a Document,
    mut d: &'a Dictionary,
    key: &[u8],
) -> Option<&'a Object> {
    for _ in 0..128 {
        if d.has(key) {
            return entry(doc, d, key);
        }
        d = entry(doc, d, b"Parent")?.as_dict().ok()?;
    }
    None
}
/// 解开最多一个过滤器名，数组和单名的参数形态留给图像预测器检查。
fn filter<'a>(doc: &'a Document, d: &'a Dictionary) -> Checked<Option<&'a [u8]>> {
    let Some(mut v) = entry(doc, d, b"Filter") else {
        return Ok(None);
    };
    if let Object::Array(a) = v {
        if a.len() != 1 {
            return Err(Skip("multiple_stream_filters"));
        }
        v = doc.dereference(&a[0])?.1;
    }
    v.as_name()
        .map(Some)
        .map_err(|_| Skip("unsupported_stream_filter"))
}
/// 分段解压并保留一字节的越界检测，压缩流截断或尾随数据都视为格式错误。
pub(super) fn inflate(compressed: &[u8], max: usize) -> Checked<Vec<u8>> {
    use flate2::{Decompress, FlushDecompress, Status};
    let mut d = Decompress::new(true);
    let mut out = Vec::with_capacity(max.min(65536));
    let mut buf = [0; 32768];
    loop {
        let (a, b) = (d.total_in(), d.total_out());
        let n = buf.len().min(max - out.len() + 1);
        let status = d
            .decompress(
                &compressed[a as usize..],
                &mut buf[..n],
                FlushDecompress::None,
            )
            .map_err(|_| invalid("Invalid compressed PDF stream"))?;
        if d.total_out() > max as u64 {
            return Err(limit("Decoded PDF stream exceeds adaptation budget").into());
        }
        out.extend_from_slice(&buf[..(d.total_out() - b) as usize]);
        if status == Status::StreamEnd {
            if d.total_in() == compressed.len() as u64 {
                return Ok(out);
            }
            break;
        }
        if (a, b) == (d.total_in(), d.total_out()) {
            break;
        }
    }
    Err(invalid("Truncated or trailing PDF stream data").into())
}
/// 处理无预测的短内容流、ICC 及图像数据，原始流直接借用。
fn bounded<'a>(doc: &Document, s: &'a Stream, max: usize) -> Checked<Cow<'a, [u8]>> {
    if let Some(parms) = entry(doc, &s.dict, b"DecodeParms")
        && match parms {
            Object::Null | Object::Boolean(false) | Object::Integer(0) => false,
            Object::Array(a) => !a.is_empty(),
            Object::Dictionary(d) => !d.is_empty(),
            _ => true,
        }
    {
        return Err(Skip("stream_decode_parameters"));
    }
    match filter(doc, &s.dict)? {
        Some(b"FlateDecode") => inflate(&s.content, max).map(Cow::Owned),
        Some(_) => Err(Skip("unsupported_stream_filter")),
        None if s.content.len() > max => Err(limit("PDF stream exceeds adaptation budget").into()),
        None => Ok(Cow::Borrowed(&s.content)),
    }
}
/// 严格读取单页，含表单、可选图层或加密的文档原样保留。
fn open(data: &[u8]) -> Checked<(Document, ObjectId)> {
    let doc = match Document::load_mem_with_options(
        data,
        LoadOptions {
            strict: true,
            ..Default::default()
        },
    ) {
        Ok(doc) => doc,
        Err(lopdf::Error::InvalidPassword | lopdf::Error::Decryption(_)) => {
            return Err(Skip("encrypted_pdf"));
        }
        Err(e) => return Err(e.into()),
    };
    if doc.is_encrypted() || doc.trailer.has(b"Encrypt") {
        return Err(Skip("encrypted_pdf"));
    }
    let mut pages = doc.page_iter();
    let page = pages.next().ok_or(Skip("page_count"))?;
    if pages.next().is_some() {
        return Err(Skip("page_count"));
    }
    drop(pages);
    let root = doc.catalog()?;
    if root.has(b"AcroForm") || root.has(b"OCProperties") {
        return Err(Skip("document_layers_or_forms"));
    }
    Ok((doc, page))
}
/// 读取完全铺满单页的 RGB 图像。低于宽度门槛、超预算及存在额外绘制的页面均返回空。
pub fn read_single_image_rgb(
    pdf_bytes: &[u8],
    min_width: usize,
    max_pixels: usize,
) -> Result<Option<ImageArray>> {
    Limits::default().read_rgb(pdf_bytes, min_width, max_pixels)
}
/// 验证独立单图 PDF，输出来源身份、原始变换矩阵、规范化图像与分页后的文档。
pub fn prepare_single_image_pdf(
    pdf_bytes: &[u8],
    pagination: ImagePaginationOptions,
) -> Result<PreparedSingleImagePdf> {
    Limits::default().single_pdf(pdf_bytes, pagination)
}
impl Limits {
    /// 窄页探测用于大文档预检，不在非单图页上渲染或申请像素。
    pub(crate) fn read_rgb(
        &self,
        data: &[u8],
        min_width: usize,
        max_pixels: usize,
    ) -> Result<Option<ImageArray>> {
        let options = ImagePaginationOptions {
            max_source_pixels: max_pixels,
            ..Default::default()
        };
        options.validate()?;
        if data.len() > MAX_FILE {
            return Ok(None);
        }
        let read = || -> Checked<ImageArray> {
            let (doc, id) = open(data)?;
            let page = doc.get_dictionary(id)?;
            let item = drawing::inspect(&doc, page, false)?;
            let d = &item.image.dict;
            if item.rotation != 0
                || entry(&doc, d, b"Width")
                    .and_then(|v| v.as_i64().ok())
                    .is_none_or(|v| v < 0 || (v as usize) < min_width)
                || name(entry(&doc, d, b"ColorSpace")) != Some(b"DeviceRGB".as_slice())
            {
                return Err(Skip("not_rgb"));
            }
            let samples = samples::get(&doc, &item, &options, self, false)?;
            samples.rgb()
        };
        match read() {
            Ok(rgb) => Ok(Some(rgb)),
            Err(Skip(_)) => Ok(None),
            Err(Fail(e))
                if e.format
                    == Some(docvortex_schema::FormatException::ImagePaginationLimitError) =>
            {
                Ok(None)
            }
            Err(Fail(e)) => Err(e),
        }
    }
    /// 提取失败中的不适用结果保留完整输入字节，避免调用方重建 PDF。
    pub(crate) fn single_pdf(
        &self,
        data: &[u8],
        o: ImagePaginationOptions,
    ) -> Result<PreparedSingleImagePdf> {
        o.validate()?;
        if !data.starts_with(b"%PDF-") {
            return Err(invalid("Expected PDF bytes"));
        }
        if data.len() > MAX_FILE {
            return Err(limit("PDF input exceeds adaptation byte budget"));
        }
        let identity = digest(data);
        let extracted = open(data)
            .and_then(|(doc, id)| extract(&doc, doc.get_dictionary(id)?, &o, self, false, false));
        match extracted {
            Err(Skip(reason)) => Ok(PreparedSingleImagePdf {
                status: SingleImageStatus::NotApplicable,
                pdf_bytes: data.to_vec(),
                source_pdf_sha256: identity,
                plan: None,
                source_image_bytes: None,
                source_matrix: None,
                source_image_sha256: None,
                reason: Some(reason.into()),
            }),
            Err(Fail(e)) => Err(e),
            Ok((img, matrix, intent)) => {
                let r = self.prepare(&img, Some(o), &intent, false)?;
                Ok(PreparedSingleImagePdf {
                    status: SingleImageStatus::Prepared,
                    pdf_bytes: r.pdf_bytes,
                    plan: Some(r.plan),
                    source_pdf_sha256: identity,
                    source_image_sha256: Some(digest(&img)),
                    source_image_bytes: Some(img),
                    source_matrix: Some(matrix),
                    reason: None,
                })
            }
        }
    }
    /// 捕获文件中单独配置单图内存线的差分入口。
    #[cfg(feature = "validation")]
    pub fn check_single(
        &self,
        data: &[u8],
        o: ImagePaginationOptions,
    ) -> Result<PreparedSingleImagePdf> {
        self.single_pdf(data, o)
    }
    /// 按次使用原测试门槛核验提取 RGB 的行为。
    #[cfg(feature = "validation")]
    pub fn check_rgb(&self, data: &[u8], w: usize, max: usize) -> Result<Option<ImageArray>> {
        self.read_rgb(data, w, max)
    }
}
/// 考虑 PDF 旋转后的嵌入像素尺寸，窄图不触发留白页自动切分。
pub(crate) fn long_image(
    doc: &Document,
    d: &Dictionary,
    rotation: i32,
    o: &ImagePaginationOptions,
) -> bool {
    let get = |k: &[u8]| {
        entry(doc, d, k)
            .and_then(|x| x.as_i64().ok())
            .unwrap_or_default()
    };
    let (mut w, mut h) = (get(b"Width"), get(b"Height"));
    if matches!(rotation, 90 | 270) {
        std::mem::swap(&mut w, &mut h)
    }
    w >= 400 && (h as f64) > w as f64 * o.target_aspect_ratio.get() * 1.5
}
/// 单图适配与原生长页处理共享绘制、颜色、旋转核验。探测阶段的绘制超限只停用该策略。
pub(super) fn extract(
    doc: &Document,
    page: &Dictionary,
    o: &ImagePaginationOptions,
    l: &Limits,
    probe: bool,
    letterboxed: bool,
) -> Checked<(Vec<u8>, [f64; 6], String)> {
    let item = match drawing::inspect(doc, page, letterboxed) {
        Err(Fail(e)) if probe && e.format.is_some() => return Err(Skip("drawing_probe_limit")),
        other => other?,
    };
    if letterboxed && !long_image(doc, &item.image.dict, item.rotation, o) {
        return Err(Skip("embedded_image_not_long"));
    }
    let samples = samples::get(doc, &item, o, l, letterboxed)?;
    let payload = samples.payload(item.rotation)?;
    let intent = if letterboxed {
        item.intent
    } else {
        "/Perceptual"
    };
    Ok((payload, item.matrix, intent.into()))
}
