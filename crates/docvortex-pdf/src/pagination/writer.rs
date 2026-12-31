//! 仅复制可达对象。文档中各原页通过共享的对象映射复用字体和图片。
use super::*;
use docvortex_pagination::PixelEncoding;
use flate2::{Compression, write::ZlibEncoder};
use libjpeg_turbo_rs::{Encoder, PixelFormat, Subsampling};
use lopdf::dictionary;
use std::{collections::HashMap, io::Write};

type Objects = HashMap<ObjectId, ObjectId>;
/// 克隆对象时先占用目标编号，再解析引用，兼容对象环和跨资源共享。
fn copy(
    src: &Document,
    out: &mut Document,
    seen: &mut Objects,
    obj: &Object,
    depth: usize,
) -> Checked<Object> {
    if depth > 256 {
        return Err(Structure);
    }
    Ok(match obj {
        Object::Reference(id) => {
            if let Some(dest) = seen.get(id) {
                return Ok((*dest).into());
            }
            let dest = out.new_object_id();
            seen.insert(*id, dest);
            let v = copy(src, out, seen, src.get_object(*id)?, depth + 1)?;
            out.objects.insert(dest, v);
            dest.into()
        }
        Object::Array(a) => Object::Array(
            a.iter()
                .map(|v| copy(src, out, seen, v, depth + 1))
                .collect::<Checked<_>>()?,
        ),
        Object::Dictionary(d) => copy_dict(src, out, seen, d, depth)?.into(),
        Object::Stream(s) => {
            // 严格克隆必须能读取源流长度，不能把解析器尚未读出的内容写成空流。
            let len = field(src, &s.dict, b"Length")?.ok_or(Structure)?.as_i64()?;
            if usize::try_from(len).ok() != Some(s.content.len()) {
                return Err(Structure);
            }
            Stream::new(
                copy_dict(src, out, seen, &s.dict, depth)?,
                s.content.clone(),
            )
            .into()
        }
        _ => obj.clone(),
    })
}
/// 递归替换资源内部的间接对象编号；读取到重复键时中止合并。
fn copy_dict(
    src: &Document,
    out: &mut Document,
    seen: &mut Objects,
    d: &Dictionary,
    depth: usize,
) -> Checked<Dictionary> {
    let mut result = Dictionary::new();
    for (k, v) in preflight::strict(d)? {
        result.set(k.clone(), copy(src, out, seen, v, depth + 1)?)
    }
    Ok(result)
}
/// 常规字符串元数据可选，忽略已损坏或不可解析的 Info。
fn metadata(src: &Document) -> Dictionary {
    let mut dest = Dictionary::new();
    if let Ok(Some(info)) = field(src, &src.trailer, b"Info")
        && let Some(d) = as_dict(info)
    {
        for key in [
            b"Title".as_slice(),
            b"Author",
            b"Subject",
            b"Keywords",
            b"Creator",
        ] {
            if let Ok(Some(v @ Object::String(..))) = field(src, d, key) {
                dest.set(key, v.clone())
            }
        }
    }
    dest
}
pub struct Combined<'a> {
    source: &'a Document,
    pub pdf: Document,
    seen: Objects,
    root: Dictionary,
    parent: ObjectId,
    kids: Vec<Object>,
}
impl<'a> Combined<'a> {
    /// 分片文档和整篇合并使用同一页树装配器。
    pub fn new(r: &'a Document) -> Checked<Self> {
        let mut pdf = Document::with_version(r.version.as_str().max("1.3"));
        let parent = pdf.new_object_id();
        let info = metadata(r);
        if !info.is_empty() {
            let id = pdf.add_object(info);
            pdf.trailer.set("Info", id);
        }
        let root = dictionary! {"Type"=>"Catalog","Pages"=>parent};
        Ok(Self {
            source: r,
            pdf,
            seen: HashMap::new(),
            root,
            parent,
            kids: vec![],
        })
    }
    /// 可选内容组须与原页资源引用同一份目标对象。
    pub fn layers(&mut self) -> Checked<()> {
        let d = self.source.catalog()?;
        if field(self.source, d, b"OCProperties")?.is_some() {
            let properties = self.clone_object(d.get(b"OCProperties")?)?;
            self.root.set("OCProperties", properties)
        }
        Ok(())
    }
    /// 复用已映射的资源对象。
    pub fn clone_object(&mut self, v: &Object) -> Checked<Object> {
        copy(self.source, &mut self.pdf, &mut self.seen, v, 0)
    }
    /// 复用来自原件的资源表，矢量页额外提升的对象单独添加。
    pub fn resources(&mut self, d: &Dictionary) -> Checked<Object> {
        let res = dict(self.source, d, b"Resources")?;
        if !res.is_empty()
            && let Ok(v @ Object::Reference(_)) = d.get(b"Resources")
        {
            return self.clone_object(v);
        }
        let mapped = copy_dict(self.source, &mut self.pdf, &mut self.seen, res, 0)?;
        Ok(self.pdf.add_object(mapped).into())
    }
    /// 按最终页序设置父引用和子页列表。
    pub fn append(&mut self, mut page: Dictionary) {
        page.set("Parent", self.parent);
        self.kids.push(self.pdf.add_object(page).into())
    }
    /// 复制未拆分原页，保留已展开的继承字段。
    pub fn passthrough(&mut self, d: &Dictionary) -> Checked<()> {
        let page = copy_dict(self.source, &mut self.pdf, &mut self.seen, d, 0)?;
        self.append(page);
        Ok(())
    }
    /// 只有矢量页的外部对象键集合不变，才直接复用原件资源表。
    pub fn import(&mut self, part: &PreparedLongPagePdf, source: &Dictionary) -> Checked<()> {
        let r = Document::load_mem(&part.pdf_bytes)?;
        let pages = r.get_pages();
        if pages.len() != part.page_mappings.len() {
            return Err(Structure);
        }
        let mut shared = None;
        if part.strategy == Some(PageStrategy::VectorSplit) {
            let orig = dict(
                self.source,
                dict(self.source, source, b"Resources")?,
                b"XObject",
            )?;
            let generated = r.get_dictionary(*pages.values().next().ok_or(Structure)?)?;
            let other = dict(&r, dict(&r, generated, b"Resources")?, b"XObject")?;
            if orig.len() == other.len() && orig.iter().all(|(k, _)| other.has(k)) {
                shared = Some(self.resources(source)?)
            }
        }
        let mut ids = HashMap::new();
        for id in pages.values() {
            let mut d = r.get_dictionary(*id)?.clone();
            d.remove(b"Parent");
            if shared.is_some() {
                d.remove(b"Resources");
            }
            let mut output = copy_dict(&r, &mut self.pdf, &mut ids, &d, 0)?;
            if let Some(obj) = &shared {
                output.set("Resources", obj.clone())
            }
            self.append(output)
        }
        Ok(())
    }
    /// 写出目录、页树、交叉引用和完整 PDF 字节。
    pub fn finish(mut self) -> Checked<Vec<u8>> {
        self.pdf.objects.insert(
            self.parent,
            dictionary! {"Type"=>"Pages","Count"=>self.kids.len() as i64,"Kids"=>self.kids}.into(),
        );
        let root = self.pdf.add_object(self.root);
        self.pdf.trailer.set("Root", root);
        let mut bytes = vec![];
        self.pdf
            .save_to(&mut bytes)
            .map_err(|e| invalid(e.to_string()))?;
        Ok(bytes)
    }
}
/// 采用与图片分页一致的快速无损压缩级别。
pub fn deflate(data: &[u8]) -> Checked<Vec<u8>> {
    let mut out = ZlibEncoder::new(Vec::new(), Compression::fast());
    out.write_all(data).map_err(|e| invalid(e.to_string()))?;
    Ok(out.finish().map_err(|e| invalid(e.to_string()))?)
}
/// 分片独立限制像素数，PDF 页框仍按原始视觉点坐标写入。
pub fn raster(
    c: &Candidate<'_>,
    g: Grid,
    cuts: &[f64],
    encoding: PixelEncoding,
) -> Checked<Vec<u8>> {
    let mut writer = Combined::new(c.reader)?;
    let page = c.doc.page(c.index).map_err(read_error)?;
    let width = c.size[0];
    for pair in cuts.windows(2) {
        let height = pair[1] - pair[0];
        let w = g.w;
        let h = ((height * g.scale).round_ties_even() as usize).max(1);
        if w.saturating_mul(h) > c.budget() || h > i32::MAX as usize {
            return Err(limit(grid::EXCEEDED).into());
        }
        let rgb = Grid { h, ..g }.render(&page, Some(([pair[0], pair[1]], c.size[1])))?;
        let (bytes, filter) = if encoding == PixelEncoding::FlateRgb {
            (deflate(&rgb)?, "FlateDecode")
        } else {
            (
                Encoder::new(&rgb, w, h, PixelFormat::Rgb)
                    .quality(95)
                    .subsampling(Subsampling::S444)
                    .encode()
                    .map_err(|e| invalid(e.to_string()))?,
                "DCTDecode",
            )
        };
        let image=writer.pdf.add_object(Stream::new(dictionary!{"Type"=>"XObject","Subtype"=>"Image","Filter"=>filter,"Width"=>w as i64,"Height"=>h as i64,"ColorSpace"=>"DeviceRGB","BitsPerComponent"=>8},bytes));
        let draw = format!("q\n{width:.10} 0 0 {height:.10} 0 0 cm\n/Image0 Do\nQ\n");
        let stream = writer
            .pdf
            .add_object(Stream::new(Dictionary::new(), draw.into_bytes()));
        writer.append(dictionary!{"Type"=>"Page","MediaBox"=>vec![0.into(),0.into(),width.into(),height.into()],"Resources"=>dictionary!{"XObject"=>dictionary!{"Image0"=>image}},"Contents"=>stream});
    }
    writer.finish()
}
