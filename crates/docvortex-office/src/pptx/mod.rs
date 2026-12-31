//! 横跨版式、母版、正文和备注部件的 PPTX 读取器。
use crate::{
    equation,
    opc::{self, Element, MAX_PART, Part, Types},
    rich::{self, Segment},
    slides, *,
};
use docvortex_schema::{BBox, FormatException};
use roxmltree::Node;
use serde_json::{Value, json};
use shapes::Shape;
type Elem<'a> = Node<'a, 'a>;
mod shapes;
mod text;
mod titles;
#[derive(Clone, Copy, Default)]
pub struct PptxModel;
struct Presentation<'a, 'i> {
    pkg: &'a Package<'i>,
    types: Types,
    size: [f64; 2],
    images: equation::ImageDecoder,
    equations: equation::OoxmlEquationDecoder,
}
/// 已知导出器遗漏 w 前缀声明时，仅补全 XML 根元素的命名空间。
fn normalize(mut xml: String) -> String {
    if xml.contains("w:") && !xml.contains("xmlns:w=") {
        let pos = xml
            .match_indices('<')
            .find(|(i, _)| {
                xml.as_bytes()
                    .get(i + 1)
                    .is_some_and(u8::is_ascii_alphabetic)
            })
            .map(|v| v.0);
        if let Some(i) = pos
            && let Some(end) = xml[i..].find([' ', '\r', '\n', '\t', '>', '/'])
        {
            xml.insert_str(i + end, &format!(" xmlns:w=\"{}\"", opc::WORD))
        }
    }
    xml
}
/// 读取版式、母版、备注等可选关联部件。
fn linked(pkg: &Package<'_>, source: &Part, kind: &str) -> Option<(Part, String)> {
    let path = &source
        .rels
        .iter()
        .find(|r| r.kind == kind && !r.external)?
        .target;
    Some((
        Part::load(pkg, path, false).ok()?,
        normalize(pkg.xml(path, MAX_PART).ok()?),
    ))
}
impl PptxModel {
    /// 顺着演示文稿的 sldIdLst 读取，备注不会消耗首张内容页的标题资格。
    pub fn predict(&self, data: &[u8]) -> Result<RawPages> {
        if data.starts_with(b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1") {
            return Err(invalid(
                "Legacy binary PPT files are not supported; convert the file to PPTX before parsing.",
            ));
        }
        let pkg = Package::probe(data)?.ok_or_else(|| {
            DocumentError::format(FormatException::NotZipFile, "File is not a zip file")
        })?;
        pkg.validate_ooxml()?;
        let path = opc::main_part(&pkg, FileSuffix::Pptx)?;
        let main = Part::load(&pkg, &path, true)?;
        let xml = normalize(pkg.xml(&path, MAX_PART)?);
        let doc = opc::parse(&xml)?;
        let root = doc.root_element();
        let extent = root.child("sldSz");
        let axis = |k, default| {
            extent
                .and_then(|n| n.number::<i64>(k))
                .filter(|n| *n != 0)
                .unwrap_or(default) as f64
        };
        let mut state = Presentation {
            pkg: &pkg,
            types: Types::load(&pkg)?,
            size: [axis("cx", 9144000), axis("cy", 6858000)],
            images: Default::default(),
            equations: Default::default(),
        };
        let mut pages = vec![];
        let mut seen = false;
        if let Some(list) = root.child("sldIdLst") {
            for n in list.children().filter(|n| n.name() == "sldId") {
                let Some(path) = opc::relation_id(n).and_then(|id| main.path(id)) else {
                    continue;
                };
                let part = Part::load(&pkg, path, false)?;
                let xml = normalize(pkg.xml(path, MAX_PART)?);
                let doc = opc::parse(&xml)?;
                let layout = linked(&pkg, &part, "slideLayout");
                let master = layout
                    .as_ref()
                    .and_then(|(layout, _)| linked(&pkg, layout, "slideMaster"));
                let layout = layout.as_ref().and_then(|(_, s)| opc::parse(s).ok());
                let master = master.as_ref().and_then(|(_, s)| opc::parse(s).ok());
                let shapes = shapes::flatten(
                    doc.root_element(),
                    layout.as_ref().map(|d| d.root_element()),
                    master.as_ref().map(|d| d.root_element()),
                );
                let mut groups = vec![];
                for (i, &shape) in shapes.iter().enumerate() {
                    let blocks = state.blocks(shape, &shapes[i + 1..], &part, false)?;
                    groups.push((shape.bbox, blocks));
                }
                let mut page = slides::arrange(groups);
                let visible = !page.is_empty();
                if let Some((notes, xml)) = linked(&pkg, &part, "notesSlide")
                    && let Ok(doc) = opc::parse(&xml)
                {
                    for shape in shapes::flatten(doc.root_element(), None, None) {
                        page.extend(state.blocks(shape, &[], &notes, true)?)
                    }
                }
                titles::apply(&mut page, visible && !seen);
                seen |= visible;
                pages.push(page)
            }
        }
        raw_pages(pages)
    }
}
/// 独立公式在备注中使用内联形式。
fn formula(latex: String, notes: bool) -> Value {
    if notes {
        json!({"type":"page_footnote","content":[{"type":"equation_inline","content":latex}]})
    } else {
        json!({"type":"equation","content":latex})
    }
}
impl Presentation<'_, '_> {
    /// 优先选择嵌入的 SVG 部件。忽略所有外部链接。
    fn image(&self, n: Elem<'_>, part: &Part, svg: bool) -> Option<(Vec<u8>, String)> {
        for kind in ["svgBlip", "blip"] {
            if !svg && kind == "svgBlip" {
                continue;
            }
            for b in n.descendants().filter(|b| b.name() == kind) {
                let Some(path) = b.attr("embed").and_then(|id| part.path(id)) else {
                    continue;
                };
                if let Some(data) = self.pkg.optional(path, MAX_PART) {
                    return Some((data, self.types.mime(path).into()));
                }
            }
        }
        None
    }
    /// 图片内的公式优先于过滤规则，SVG 无法解码时才读取备用图片。
    fn picture(&mut self, n: Elem<'_>, part: &Part, skip: bool, notes: bool) -> Option<Value> {
        let (data, mime) = self.image(n, part, true)?;
        if let Some(latex) = self.images.probe(&data, "", &mime).latex {
            return Some(formula(latex, notes));
        }
        if skip || notes {
            return None;
        }
        let mut src = self.images.preview(&data, "", &mime, None);
        if src.is_none()
            && mime == "image/svg+xml"
            && let Some((fallback, other)) = self.image(n, part, false)
            && other != mime
        {
            src = self.images.preview(&fallback, "", &other, None);
        }
        let mut image = json!({"type":"image","image_base64":src?});
        if let Some(alt) = n
            .descendants()
            .filter(|c| c.name() == "cNvPr")
            .map(|c| c.attr_s("descr").trim())
            .find(|s| !s.is_empty())
        {
            image["content"] = json!(alt)
        }
        Some(image)
    }
    /// OLE 只处理已确认的公式程序，其他嵌入内容不会执行。
    fn object(
        &mut self,
        n: Elem<'_>,
        ole: Elem<'_>,
        part: &Part,
        notes: bool,
    ) -> Result<Vec<Value>> {
        let prog = ole.attr_s("progId");
        if !equation::equation_id(prog) {
            return Ok(vec![]);
        }
        let omml: Vec<_> = n
            .descendants()
            .filter(|c| c.name() == "oMath")
            .filter_map(text::math)
            .map(|s| formula(s, notes))
            .collect();
        if !omml.is_empty() {
            return Ok(omml);
        }
        if ole.child("link").is_none()
            && text::toggle(ole.attr_s("showAsIcon")) != Some(true)
            && let Some(data) = opc::relation_id(ole)
                .and_then(|id| part.path(id))
                .and_then(|path| self.pkg.optional(path, MAX_PART))
            && let Some(s) = self.equations.decode(&data, prog, false)?
        {
            return Ok(vec![formula(s, notes)]);
        }
        Ok(self.picture(n, part, false, notes).into_iter().collect())
    }
    /// 每个形状独立生成块组，原始顺序和排序后的顺序都保留组内结构。
    fn blocks(
        &mut self,
        shape: Shape<'_>,
        later: &[Shape<'_>],
        part: &Part,
        notes: bool,
    ) -> Result<Vec<Value>> {
        let n = shape.n;
        let mut out = vec![];
        if n.name() == "graphicFrame" {
            if let Some(ole) = n.find("oleObj") {
                return self.object(n, ole, part, notes);
            }
            if !notes {
                if let Some(tbl) = n.find("tbl") {
                    out.push(json!({"type":"table","content":text::table(tbl,shape,part)?}))
                }
                if let Some(id) = n.find("chart").and_then(opc::relation_id) {
                    let html = part.chart(self.pkg, id)?;
                    if !html.is_empty() {
                        out.push(json!({"type":"chart","content":html}))
                    }
                }
            }
        }
        if n.name() == "pic" {
            let skip = !notes && shapes::skip(shape.bbox, later, self.size);
            if let Some(b) = self.picture(n, part, skip, notes) {
                out.push(b)
            }
        }
        text::paragraphs(&mut out, shape, part, notes)?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
