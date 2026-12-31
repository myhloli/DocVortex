//! 统一使用左上角坐标绘制文字、图形、链接和图片，在输出边界转换为 PDF 用户空间。
use super::fonts::{Font, Fonts};
use crate::raster::Prepared;
use docvortex_schema::{BBox, Result, invalid};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, StringFormat, dictionary};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write,
};

pub(super) type Color = [u8; 3];
pub(super) const ACCENT: Color = [11, 111, 194];
pub(super) const TEXT: Color = [31, 41, 55];
pub(super) const BORDER: Color = [209, 213, 219];
pub(super) const MUTED: Color = [107, 114, 128];
pub(super) const SURFACE: Color = [248, 250, 252];
pub(super) const WHITE: Color = [255; 3];
pub(super) const MM: f64 = 72. / 25.4;
pub(super) const A4: [f64; 2] = [210. * MM, 297. * MM];
pub(super) const EDGE: f64 = 20. * MM + 6.;
pub(super) const FRAME: [f64; 2] = [A4[0] - 2. * EDGE, A4[1] - 2. * EDGE];

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Pos {
    pub x: f64,
    pub y: f64,
    pub scale: f64,
}
impl Pos {
    /// 数值坐标按实际 PDF 尺寸表示，默认不进行缩放。
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y, scale: 1. }
    }
    /// 沿局部坐标原点平移，保留上层容器的缩放。
    pub fn offset(self, dx: f64, dy: f64) -> Self {
        Self {
            x: self.x + dx * self.scale,
            y: self.y + dy * self.scale,
            ..self
        }
    }
    /// 在局部原点设置等比缩放，供标题、表格和原版适配复用。
    pub fn scaled(self, scale: f64) -> Self {
        Self {
            scale: self.scale * scale,
            ..self
        }
    }
}
#[derive(Default)]
struct Page {
    size: [f64; 2],
    ops: String,
    links: Vec<(BBox, String)>,
    images: BTreeMap<usize, ObjectId>,
}
pub(super) struct Canvas {
    document: Document,
    fonts: Fonts,
    images: HashMap<[u8; 32], (usize, ObjectId)>,
    anchors: HashMap<String, (usize, f64, f64)>,
    pages: Vec<Page>,
    current: Page,
}
/// 仅对非 ASCII 元数据和链接使用带 BOM 的 UTF-16 大端编码。
fn text_string(text: &str) -> Object {
    if text.is_ascii() {
        return Object::string_literal(text);
    }
    let raw = std::iter::once(0xfeffu16)
        .chain(text.encode_utf16())
        .flat_map(u16::to_be_bytes)
        .collect();
    Object::String(raw, StringFormat::Hexadecimal)
}
/// 色值在最终流中才转为浮点，避免混用十进制和 RGB 字节。
fn color(out: &mut String, rgb: Color, stroke: bool) {
    let [r, g, b] = rgb.map(|v| f64::from(v) / 255.);
    let op = if stroke { "RG" } else { "rg" };
    writeln!(out, "{r:.6} {g:.6} {b:.6} {op}").unwrap()
}

impl Canvas {
    /// 每个输出拥有独立文档、图片池、字体映射和跳转注册表。
    pub fn new() -> Self {
        Self {
            document: Document::with_version("1.4"),
            fonts: Fonts::default(),
            images: HashMap::new(),
            anchors: HashMap::new(),
            pages: vec![],
            current: Page::default(),
        }
    }
    /// 开启新页面，上一页即使为空白也保留。
    pub fn page(&mut self, size: [f64; 2]) {
        if self.current.size[0] > 0. {
            self.pages.push(std::mem::take(&mut self.current))
        }
        self.current.size = size;
    }
    /// 提供即将写出的页数，包含正在绘制的页面。
    pub fn count(&self) -> usize {
        self.pages.len() + usize::from(self.current.size[0] > 0.)
    }
    /// 写入可选取的连续文本，同时允许改变字体、基线和颜色。
    pub fn text(&mut self, pos: Pos, s: &str, font: Font, size: f64, rgb: Color) -> Result<()> {
        if s.is_empty() {
            return Ok(());
        }
        let mut x = pos.x;
        let y = self.current.size[1] - pos.y;
        let size = size * pos.scale;
        let out = &mut self.current.ops;
        color(out, rgb, false);
        let mut runs = font.runs(s).peekable();
        while let Some(run) = runs.next() {
            let left = x + size * run.offset;
            let point_size = size * run.scale;
            let baseline = y + (size - point_size) * 0.3;
            write!(
                out,
                "BT /F{} {point_size:.6} Tf 1 0 0 1 {left:.6} {baseline:.6} Tm <",
                run.font.key()
            )
            .unwrap();
            self.fonts.encode(&run, out)?;
            out.push_str("> Tj ET\n");
            if runs.peek().is_some() {
                x += run.text.chars().map(|ch| font.width(ch, size)).sum::<f64>();
            }
        }
        Ok(())
    }
    /// 调整西文行的词间距。排版结束后由调用方恢复到零。
    pub fn word_spacing(&mut self, extra: f64) {
        writeln!(self.current.ops, "BT {extra:.8} Tw ET").unwrap()
    }
    /// 记录首个实际目标，输出阶段可解析跨页前向链接。
    pub fn anchor(&mut self, key: &str, pos: Pos) {
        self.anchors.entry(key.to_owned()).or_insert((
            self.pages.len(),
            pos.x,
            self.current.size[1] - pos.y,
        ));
    }
    /// 为行内文字与占位图建立完整的矩形热区。
    pub fn link(&mut self, url: &str, at: Pos, w: f64, h: f64) {
        let bottom = at.offset(w, h);
        let height = self.current.size[1];
        self.current.links.push((
            [at.x, height - bottom.y, bottom.x, height - at.y],
            url.into(),
        ));
    }
    /// 在独立图形状态内给表格边框使用圆头端点，不污染正文的下划线或其它图元。
    pub fn round_lines(&mut self, draw: impl FnOnce(&mut Self)) {
        self.current.ops.push_str("q 1 J 1 j\n");
        draw(self);
        self.current.ops.push_str("Q\n");
    }
    /// 在指定色彩和线宽下绘制独立线段，供单元格边界、下划线和删除线使用。
    pub fn line(&mut self, start: Pos, dx: f64, dy: f64, width: f64, rgb: Color) {
        let end = start.offset(dx, dy);
        let h = self.current.size[1];
        let out = &mut self.current.ops;
        color(out, rgb, true);
        writeln!(
            out,
            "{:.6} w {:.6} {:.6} m {:.6} {:.6} l S",
            width * start.scale,
            start.x,
            h - start.y,
            end.x,
            h - end.y
        )
        .unwrap();
    }
    /// 普通表头使用一整行底色，列分隔线在绘制单元格时单独处理。
    pub fn rect(&mut self, at: Pos, w: f64, h: f64, fill: Color) {
        let out = &mut self.current.ops;
        color(out, fill, false);
        writeln!(
            out,
            "{:.6} {:.6} {:.6} {:.6} re f",
            at.x,
            self.current.size[1] - at.y - h * at.scale,
            w * at.scale,
            h * at.scale
        )
        .unwrap()
    }
    /// 以段落左下为局部原点，圆角的控制点和描边宽度随段落一起缩放。
    pub fn paragraph_box(&mut self, at: Pos, w: f64, h: f64, fill: Color, pad: f64) {
        self.box_origin(at, h);
        let out = &mut self.current.ops;
        color(out, BORDER, true);
        out.push_str("0.5 w\n");
        color(out, fill, false);
        let (x, y, r, t) = (-pad, -pad, w + pad, h + pad);
        let radius = 3.;
        let d = radius * 0.4472;
        let (lo, hi, bottom, top) = (x + radius, r - radius, y + radius, t - radius);
        let (u, v, a, b) = (x + d, r - d, y + d, t - d);
        writeln!(
            out,
            "{lo:.4} {y:.4} m {hi:.4} {y:.4} l
{v:.4} {y:.4} {r:.4} {a:.4} {r:.4} {bottom:.4} c
{r:.4} {top:.4} l {r:.4} {b:.4} {v:.4} {t:.4} {hi:.4} {t:.4} c
{lo:.4} {t:.4} l {u:.4} {t:.4} {x:.4} {b:.4} {x:.4} {top:.4} c
{x:.4} {bottom:.4} l {x:.4} {a:.4} {u:.4} {y:.4} {lo:.4} {y:.4} c h B* Q"
        )
        .unwrap();
    }
    /// 保存图形状态，并将坐标原点移至本块左下角。
    fn box_origin(&mut self, at: Pos, h: f64) {
        let y = self.current.size[1] - at.y - h * at.scale;
        writeln!(
            self.current.ops,
            "q {:.8} 0 0 {:.8} {:.5} {:.5} cm",
            at.scale, at.scale, at.x, y
        )
        .unwrap()
    }
    /// 降级说明使用单个表格单元的绘制语义，四条独立的圆头边线在角点相接。
    pub fn placeholder_box(&mut self, at: Pos, w: f64, h: f64) {
        self.box_origin(at, h);
        let out = &mut self.current.ops;
        color(out, SURFACE, false);
        writeln!(out, "0 {h:.5} {w:.4} -{h:.5} re f* 1 J 1 j").unwrap();
        color(out, BORDER, true);
        writeln!(out,"0.6 w 0 {h:.5} m {w:.4} {h:.5} l S 0 0 m {w:.4} 0 l S 0 0 m 0 {h:.5} l S {w:.4} 0 m {w:.4} {h:.5} l S Q").unwrap()
    }
    /// 用本地坐标系嵌入可信矢量路径，恢复状态后不影响后续文字对象。
    pub fn vector(&mut self, pos: Pos, commands: &str) {
        let s = pos.scale;
        writeln!(
            self.current.ops,
            "q {s:.8} 0 0 -{s:.8} {:.6} {:.6} cm\n{commands}\nQ",
            pos.x,
            self.current.size[1] - pos.y
        )
        .unwrap()
    }
    /// 图片按源字节摘要复用，同一部件在不同页面可以使用不同的旋转和变换。
    pub fn image(&mut self, pos: Pos, image: &Prepared, w: f64, h: f64, angle: u16) -> Result<()> {
        let key = Sha256::digest(&image.data).into();
        let (id, reference) = if let Some(item) = self.images.get(&key) {
            *item
        } else {
            let reference = image_object(&mut self.document, image)?;
            let item = (self.images.len() + 1, reference);
            self.images.insert(key, item);
            item
        };
        self.current.images.insert(id, reference);
        let (w, h) = (w * pos.scale, h * pos.scale);
        let (x, y) = (pos.x, self.current.size[1] - pos.y - h);
        let matrix = match angle {
            90 => [0., -h, w, 0., x, y + h],
            180 => [-w, 0., 0., -h, x + w, y + h],
            270 => [0., h, -w, 0., x + w, y],
            _ => [w, 0., 0., h, x, y],
        };
        let ops = &mut self.current.ops;
        ops.push_str("q ");
        for n in matrix {
            write!(ops, "{n:.6} ").unwrap()
        }
        writeln!(ops, "cm /Im{id} Do Q").unwrap();
        Ok(())
    }
    /// 合并页面树、内部跳转、外部 URI 和字体资源，固定无关的时间字段以便重复导出。
    pub fn finish(mut self, title: &str, original: bool) -> Result<Vec<u8>> {
        if self.current.size[0] > 0. {
            self.pages.push(self.current)
        }
        let doc = &mut self.document;
        let tree = doc.new_object_id();
        let ids: Vec<_> = self.pages.iter().map(|_| doc.new_object_id()).collect();
        let fonts = self.fonts.resources(doc)?;
        for (page, &id) in self.pages.into_iter().zip(&ids) {
            let [w, h] = page.size;
            let content = doc.add_object(Stream::new(Dictionary::new(), page.ops.into_bytes()));
            let mut objects = Dictionary::new();
            for (key, reference) in page.images {
                objects.set(format!("Im{key}"), reference)
            }
            let mut entry = dictionary! {
                "Type"=>"Page","Parent"=>tree,"Contents"=>content,
                "MediaBox"=>vec![0.into(),0.into(),w.into(),h.into()],
                "Resources"=>dictionary!{"Font"=>fonts,"XObject"=>objects}
            };
            let mut links = vec![];
            for (rect, url) in page.links {
                let mut a = dictionary! {"Type"=>"Annot","Subtype"=>"Link","Rect"=>rect.map(Object::from).to_vec(),"Border"=>vec![0.into(),0.into(),0.into()]};
                if let Some(key) = url.strip_prefix('#') {
                    let Some(&(index, x, y)) = self.anchors.get(key) else {
                        continue;
                    };
                    a.set(
                        "Dest",
                        vec![
                            ids[index].into(),
                            "XYZ".into(),
                            x.into(),
                            y.into(),
                            0.into(),
                        ],
                    );
                } else {
                    a.set(
                        "A",
                        dictionary! {"Type"=>"Action","S"=>"URI","URI"=>text_string(&url)},
                    );
                }
                links.push(doc.add_object(a).into());
            }
            if !links.is_empty() {
                entry.set("Annots", Object::Array(links))
            }
            doc.objects.insert(id, entry.into());
        }
        let kids = ids.iter().copied().map(Object::Reference).collect();
        doc.objects.insert(
            tree,
            dictionary! {"Type"=>"Pages","Count"=>ids.len() as i64,"Kids"=>Object::Array(kids)}
                .into(),
        );
        let root =
            doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree,"PageMode"=>"UseNone"});
        let subject = if original {
            "Original block layout rendering from MiddleJson"
        } else {
            "Semantic document rendering from MiddleJson"
        };
        let time = Object::string_literal("D:20000101000000+00'00'");
        let info=doc.add_object(dictionary!{
            "Author"=>text_string("DocVortex"),"Title"=>text_string(title),"Creator"=>text_string("DocVortex PDF Renderer"),
            "Subject"=>text_string(subject),"Keywords"=>text_string("DocVortex, MiddleJson, PDF"),
            "Producer"=>text_string(concat!("DocVortex-RS ",env!("CARGO_PKG_VERSION"))),
            "CreationDate"=>time.clone(),"ModDate"=>time,"Trapped"=>"False"
        });
        doc.trailer.set("Root", root);
        doc.trailer.set("Info", info);
        doc.compress();
        let mut out = vec![];
        doc.save_to(&mut out)?;
        Ok(out)
    }
}

/// JPEG 保留原始编码，其余格式使用无损压缩及单独的透明度掩模。
fn image_object(doc: &mut Document, image: &Prepared) -> Result<ObjectId> {
    if image.ext == "jpg" {
        let dict = dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>image.width as i64,"Height"=>image.height as i64,
        "ColorSpace"=>if image.gray{"DeviceGray"}else{"DeviceRGB"},"BitsPerComponent"=>8,"Filter"=>"DCTDecode"};
        return Ok(doc.add_object(Stream::new(dict, image.data.to_vec())));
    }
    let decoded = image::load_from_memory(&image.data).map_err(|e| invalid(e.to_string()))?;
    let gray = decoded.color().channel_count() <= 2;
    let mut dict = dictionary! {"Type"=>"XObject","Subtype"=>"Image","Width"=>decoded.width() as i64,"Height"=>decoded.height() as i64,
    "ColorSpace"=>if gray{"DeviceGray"}else{"DeviceRGB"},"BitsPerComponent"=>8};
    if decoded.color().has_alpha() {
        let alpha: Vec<u8> = decoded.to_rgba8().pixels().map(|p| p.0[3]).collect();
        if alpha.iter().any(|&x| x != 255) {
            let mut mask = dict.clone();
            mask.set("ColorSpace", "DeviceGray");
            let mask = doc.add_object(Stream::new(mask, alpha));
            dict.set("SMask", mask)
        }
    }
    let raw = if gray {
        decoded.into_luma8().into_raw()
    } else {
        decoded.into_rgb8().into_raw()
    };
    Ok(doc.add_object(Stream::new(dict, raw)))
}
impl Canvas {
    /// 旋转一个局部绘制组，链接不受内容流矩阵控制，因此单独变换注释矩形。
    pub fn rotated(
        &mut self,
        at: Pos,
        size: [f64; 2],
        angle: u16,
        paint: impl FnOnce(&mut Self, Pos) -> Result<()>,
    ) -> Result<()> {
        let h = self.current.size[1];
        let x = at.x;
        let y = h - at.y;
        let [w, t] = size.map(|v| v * at.scale);
        let [a, b, c, d, e, f] = match angle {
            90 => [0., -1., 1., 0., x + w - h, y],
            180 => [-1., 0., 0., -1., x + w, y - t + h],
            270 => [0., 1., -1., 0., x + h, y - t],
            _ => return paint(self, at),
        };
        let start = self.current.links.len();
        writeln!(self.current.ops, "q {a} {b} {c} {d} {e:.7} {f:.7} cm").unwrap();
        let result = paint(self, Pos::new(0., 0.).scaled(at.scale));
        self.current.ops.push_str("Q\n");
        let map = |x: f64, y: f64| (x * a + y * c + e, x * b + y * d + f);
        for (rect, _) in &mut self.current.links[start..] {
            let (x0, y0) = map(rect[0], rect[1]);
            let (x1, y1) = map(rect[2], rect[3]);
            *rect = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)]
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 从同一份内容构造前向跳转、复合字体和 Unicode 回退的双页样例。
    fn example() -> Vec<u8> {
        let mut canvas = Canvas::new();
        canvas.page(A4);
        let origin = Pos::new(52., 68.);
        canvas
            .text(origin, "Document •", Font::Unicode, 18., TEXT)
            .unwrap();
        canvas
            .text(origin.offset(0., 27.), "Word", Font::Body, 18., TEXT)
            .unwrap();
        canvas
            .text(
                origin.offset(70., 27.),
                "中文转换测试",
                Font::Han,
                18.,
                TEXT,
            )
            .unwrap();
        canvas
            .text(origin.offset(0., 62.), "かなカナ", Font::Kana, 18., TEXT)
            .unwrap();
        canvas
            .text(origin.offset(0., 92.), "한글", Font::Hangul, 18., TEXT)
            .unwrap();
        canvas
            .text(origin.offset(0., 122.), "π Ω – ✓", Font::Unicode, 18., TEXT)
            .unwrap();
        canvas.link("#target", origin, 160., 30.);
        canvas.page([180., 180.]);
        canvas.anchor("target", Pos::new(20., 20.));
        canvas
            .text(Pos::new(20., 20.), "End", Font::Bold, 12., ACCENT)
            .unwrap();
        canvas.finish("PDF 与中文", true).unwrap()
    }
    /// 文档对象编号、书签和字体子集按文档内顺序稳定分配，重复导出不应改变内容。
    #[test]
    fn readback() {
        let a = example();
        let b = example();
        assert_eq!(a, b);
        let doc = Document::load_mem(&a).unwrap();
        assert_eq!(doc.get_pages().len(), 2);
        assert_eq!(
            doc.get_page_annotations(doc.get_pages()[&1]).unwrap().len(),
            1
        );
        assert!((Font::Body.measure("alpha", 8.5) - 20.791).abs() < 0.01);
    }
    /// 保存实际 PDF 文件供独立阅读器验证，日常单元测试不写工作目录。
    #[test]
    #[ignore = "生成双页 PDF 供诊断回读"]
    fn save_example() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../output/exports/pdf-fonts.pdf");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, example()).unwrap();
    }
}
