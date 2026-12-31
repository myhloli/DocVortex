//! 图像页按生成顺序直接写入输出缓冲。只保留对象偏移和页引用，流长度后置，避免整本像素或压缩副本常驻。
use super::*;
use flate2::{Compression, write::ZlibEncoder};
use libjpeg_turbo_rs::{Encoder, PixelFormat, Subsampling};
use std::io::Write;

pub(crate) const BAD_PROFILE: &str = "Image color profile does not match the frozen plan";
pub(crate) const BAD_GEOMETRY: &str = "Image does not match the plan's normalized geometry";
pub(crate) const BAD_PIXELS: &str = "Image pixels do not match the frozen plan";
pub(crate) const BAD_JPEG: &str = "Frozen plan requires a compatible baseline JPEG source";

/// 从冻结计划恢复颜色渲染意图，仅允许 PDF 规定的四个名称。
pub(crate) fn intent(plan: &ImagePaginationPlan) -> Result<&str> {
    let s = plan
        .diagnostics
        .iter()
        .find(|x| x.code == "pdf_image_rendering_intent")
        .map_or("/Perceptual", |x| x.message.as_str());
    validate_intent(s)?;
    Ok(s)
}
/// 直接写入 PDF 名称前必须检查输入，阻止外部字符串进入字典。
pub(crate) fn validate_intent(s: &str) -> Result<()> {
    if matches!(
        s,
        "/Perceptual" | "/RelativeColorimetric" | "/AbsoluteColorimetric" | "/Saturation"
    ) {
        Ok(())
    } else {
        Err(invalid("Invalid PDF image rendering intent"))
    }
}
/// 和 pypdf 的 FloatObject 一致，页框保留八位数量级精度。
fn point(x: f64) -> String {
    let precision = (8 - x.abs().log10() as i32).max(1) as usize;
    format!("{x:.precision$}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
/// 把固定内容和图像分别放入对象表。目录、页树、生产者的对象号预留到收尾。
pub(crate) struct Writer {
    bytes: Vec<u8>,
    offsets: Vec<usize>,
    pages: Vec<usize>,
    color: String,
    dpi: f64,
    fold: bool,
    legacy: bool,
}
impl Writer {
    /// 初始化页树并在各页间共享唯一的 ICC 流。
    pub fn new(
        dpi: f64,
        profile: Option<&[u8]>,
        intent: &str,
        fold: bool,
        legacy: bool,
    ) -> Result<Self> {
        validate_intent(intent)?;
        let mut w = Self {
            bytes: b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec(),
            offsets: vec![0; 4],
            pages: Vec::new(),
            color: "/DeviceRGB".into(),
            dpi,
            fold,
            legacy,
        };
        if let Some(bytes) = profile {
            let id = w.begin();
            write!(
                w.bytes,
                "<< /N 3 /Alternate /DeviceRGB /Length {} >>\nstream\n",
                bytes.len()
            )
            .unwrap();
            w.bytes.extend_from_slice(bytes);
            w.bytes.extend_from_slice(b"\nendstream\nendobj\n");
            w.color = format!("[/ICCBased {id} 0 R] /Intent {intent}");
        }
        Ok(w)
    }
    /// 在偏移表中登记对象位置。
    fn object(&mut self, id: usize) {
        self.offsets[id] = self.bytes.len();
        writeln!(self.bytes, "{id} 0 obj").unwrap();
    }
    /// 为流、长度和页面分配顺序对象号。
    fn begin(&mut self) -> usize {
        let id = self.offsets.len();
        self.offsets.push(0);
        self.object(id);
        id
    }
    /// 写入图像 XObject 的头部，后置长度支持边读边压缩。
    fn image(&mut self, width: usize, height: usize, flate: bool) -> usize {
        let filter = if flate { "FlateDecode" } else { "DCTDecode" };
        let id = self.begin();
        write!(self.bytes,"<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /BitsPerComponent 8 /ColorSpace {} /Filter /{filter} /Length {} 0 R >>\nstream\n",self.color,id+1).unwrap();
        self.bytes.len()
    }
    /// 固定页矩阵和图像名称，折页独立标记以禁止后续 PDF 路径重复切分。
    fn end_image(&mut self, width: usize, height: usize, start: usize) {
        let len = self.bytes.len() - start;
        self.bytes.extend_from_slice(b"\nendstream\nendobj\n");
        let img = self.begin() - 1;
        writeln!(self.bytes, "{len}\nendobj").unwrap();
        let (w, h) = (
            width as f64 * 72. / self.dpi,
            height as f64 * 72. / self.dpi,
        );
        let (name, draw) = if self.legacy {
            ("image", format!("q {w:.6} 0 0 {h:.6} 0 0 cm /image Do Q\n"))
        } else {
            (
                "Image0",
                format!("q\n{w:.10} 0 0 {h:.10} 0 0 cm\n/Image0 Do\nQ\n"),
            )
        };
        let cmd = self.begin();
        writeln!(
            self.bytes,
            "<< /Length {} >>\nstream\n{draw}\nendstream\nendobj",
            draw.len()
        )
        .unwrap();
        let page = self.begin();
        let marker = if self.fold {
            " /DocVortexFoldPanel 1"
        } else {
            ""
        };
        let (x, y) = if self.legacy {
            (w.to_string(), h.to_string())
        } else {
            (point(w), point(h))
        };
        writeln!(self.bytes,"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {x} {y}] /Resources << /XObject << /{name} {img} 0 R >> >> /Contents {cmd} 0 R{marker} >>\nendobj").unwrap();
        self.pages.push(page);
    }
    /// 单页大图不建立完整像素数组。传入的闭包只持有分批写入器。
    pub fn stream(
        &mut self,
        w: usize,
        h: usize,
        write: impl FnOnce(&mut dyn Write) -> Result<()>,
    ) -> Result<()> {
        let start = self.image(w, h, true);
        let mut output = ZlibEncoder::new(&mut self.bytes, Compression::fast());
        write(&mut output)?;
        output.finish().map_err(|e| invalid(e.to_string()))?;
        self.end_image(w, h, start);
        Ok(())
    }
    /// 只对显式有损切片及旧单页应用质量 95 的 4:4:4 编码，直通保留全部 JPEG 原始字节。
    pub fn page(
        &mut self,
        rgb: &[u8],
        w: usize,
        h: usize,
        encoding: PixelEncoding,
        jpeg: Option<&[u8]>,
    ) -> Result<()> {
        if w.checked_mul(h).and_then(|n| n.checked_mul(3)) != Some(rgb.len()) {
            return Err(invalid(BAD_GEOMETRY));
        }
        if encoding == PixelEncoding::FlateRgb {
            return self.stream(w, h, |z| {
                z.write_all(rgb).map_err(|e| invalid(e.to_string()))
            });
        }
        let start = self.image(w, h, false);
        if encoding == PixelEncoding::PassthroughJpeg {
            self.bytes
                .extend_from_slice(jpeg.ok_or_else(|| invalid(BAD_JPEG))?);
        } else {
            let encoded = Encoder::new(rgb, w, h, PixelFormat::Rgb)
                .quality(95)
                .subsampling(Subsampling::S444)
                .encode()
                .map_err(|e| invalid(e.to_string()))?;
            self.bytes.extend_from_slice(&encoded);
        }
        self.end_image(w, h, start);
        Ok(())
    }
    /// 完成页树及交叉引用。文件不写时间戳，冻结输入按相同计划重放得到相同字节。
    pub fn finish(mut self) -> Vec<u8> {
        self.object(1);
        self.bytes
            .extend_from_slice(b"<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        self.object(2);
        write!(
            self.bytes,
            "<< /Type /Pages /Count {} /Kids [",
            self.pages.len()
        )
        .unwrap();
        for id in self.pages {
            write!(self.bytes, "{id} 0 R ").unwrap();
        }
        self.bytes.extend_from_slice(b"] >>\nendobj\n");
        self.offsets[3] = self.bytes.len();
        self.bytes
            .extend_from_slice(b"3 0 obj\n<< /Producer (DocVortex image pagination) >>\nendobj\n");
        let offset = self.bytes.len();
        let size = self.offsets.len();
        writeln!(self.bytes, "xref\n0 {size}\n0000000000 65535 f ").unwrap();
        for x in &self.offsets[1..] {
            writeln!(self.bytes, "{x:010} 00000 n ").unwrap();
        }
        writeln!(
            self.bytes,
            "trailer\n<< /Root 1 0 R /Info 3 0 R /Size {size} >>\nstartxref\n{offset}\n%%EOF"
        )
        .unwrap();
        self.bytes
    }
}

/// 纵向切片直接借用连续的行，横向折页逐行收紧到单面宽度。
pub(crate) fn encode(
    rgb: &[u8],
    plan: &ImagePaginationPlan,
    profile: Option<&[u8]>,
    jpeg: Option<&[u8]>,
    verify: bool,
) -> Result<Vec<u8>> {
    let row = plan.width_px * 3;
    if plan.height_px.checked_mul(row) != Some(rgb.len()) {
        return Err(invalid(BAD_GEOMETRY));
    }
    if plan.pixel_encoding == PixelEncoding::PassthroughJpeg && jpeg.is_none() {
        return Err(invalid(BAD_JPEG));
    }
    if verify && digest(rgb) != plan.normalized_sha256 {
        return Err(invalid(BAD_PIXELS));
    }
    let profile = profile.filter(|_| plan.normalized_icc_sha256.is_some());
    if plan.normalized_icc_sha256 != profile.map(digest) {
        return Err(invalid(BAD_PROFILE));
    }
    let mut writer = Writer::new(
        plan.options.dpi.get(),
        profile,
        intent(plan)?,
        plan.axis == Axis::X,
        plan.pixel_encoding == PixelEncoding::LegacyJpeg,
    )?;
    let mut panel = Vec::new();
    for [x0, y0, x1, y1] in plan.source_rects() {
        let frag = if plan.axis == Axis::X {
            panel.clear();
            for r in rgb.chunks_exact(row) {
                panel.extend_from_slice(&r[x0 * 3..x1 * 3]);
            }
            panel.as_slice()
        } else {
            &rgb[y0 * row..y1 * row]
        };
        writer.page(frag, x1 - x0, y1 - y0, plan.pixel_encoding, jpeg)?;
    }
    Ok(writer.finish())
}
