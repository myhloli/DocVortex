//! 工作簿值、绘图关系和 OLE 对象分别读取，不将含宏的输入交给外部 Office 进程。
use crate::{
    equation::{self, ImageDecoder, OoxmlEquationDecoder},
    opc::{self, Element, MAX_PART, Part},
    spreadsheet::{self as ss, Chart, END, Position, Projection, Sheet, Visuals},
    *,
};
use docvortex_schema::FormatException;
use roxmltree::Node;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
pub mod book;
mod drawing;
use drawing::Drawing;

pub struct XlsxModel;
impl XlsxModel {
    /// 每个工作簿独立管理公式、图像去重和物化格预算，跳过隐藏表。
    pub fn predict(&self, data: &[u8]) -> Result<RawPages> {
        let pkg = Package::probe(data)?.ok_or_else(|| {
            DocumentError::format(FormatException::NotZipFile, "File is not a zip file")
        })?;
        pkg.validate_ooxml()?;
        let book = book::load(&pkg, false)?;
        let mut projection = Projection::new(false);
        let mut sheets = vec![];
        let mut reader = Reader::default();
        for sheet in book.sheets.iter().filter(|s| !s.hidden) {
            let visuals = reader.assets(&pkg, sheet)?;
            sheets.push((sheet.title.clone(), projection.page(sheet, visuals)?))
        }
        ss::finish(sheets)
    }
}

/// 成员大小在读取前检查，防止损坏的嵌入对象占用整份工作簿的预算。
fn member(pkg: &Package<'_>, name: &str) -> Result<Option<Vec<u8>>> {
    let Some(info) = pkg.entries.get(name) else {
        return Ok(None);
    };
    if info.size > MAX_PART {
        return Err(ole::over(format!(
            "XLSX embedded part exceeds max_entry_bytes={MAX_PART}: {name}"
        )));
    }
    pkg.read(name, MAX_PART).map(Some)
}
#[derive(Default)]
struct Reader {
    native: OoxmlEquationDecoder,
    image: ImageDecoder,
    cell_images: Option<HashMap<String, String>>,
    cells: HashMap<String, String>,
}
impl Reader {
    /// WPS 图片单元格使用名称而非关系 ID 引用图片，只解析本包内的引用。
    fn mappings(pkg: &Package<'_>) -> Result<HashMap<String, String>> {
        let path = "xl/cellimages.xml";
        if !pkg.contains(path) {
            return Ok(HashMap::new());
        }
        let xml = pkg.xml(path, MAX_PART)?;
        let doc = opc::parse(&xml)?;
        // WPS 的 cellimages 关系可以省略标准 OPC Type，仍按同一包内路径规则解析。
        let bindings = pkg.xml(&opc::relations_part(path), MAX_PART)?;
        let rels = opc::parse(&bindings)?;
        let targets: HashMap<_, _> = rels
            .root_element()
            .children()
            .filter(|n| {
                n.name() == "Relationship"
                    && !n.attr_s("TargetMode").eq_ignore_ascii_case("External")
            })
            .filter_map(|n| Some((n.attr("Id")?, opc::resolve(path, n.attr("Target")?)?)))
            .collect();
        Ok(doc
            .descendants()
            .filter(|n| n.name() == "cellImage")
            .filter_map(|n| {
                let name = n.find("cNvPr")?.attr("name")?;
                let rel = n.find("blip")?.attr("embed")?;
                Some((name.to_string(), targets.get(rel)?.clone()))
            })
            .collect())
    }
    /// 与单元格文本绑定的图片优先解析公式，同一位图只编码一次。
    fn dispimg(&mut self, pkg: &Package<'_>, raw: &str) -> Option<String> {
        let name = raw.split_once('"')?.1.split_once('"')?.0;
        let refs = self
            .cell_images
            .get_or_insert_with(|| Self::mappings(pkg).unwrap_or_default());
        let path = refs.get(name)?;
        if let Some(s) = self.cells.get(path) {
            return Some(s.clone());
        }
        let data = pkg.optional(path, MAX_PART)?;
        let s = if let Some(eq) = self.image.probe(&data, path, "").latex {
            format!("<eq>{eq}</eq>")
        } else {
            let uri = self.image.preview(&data, path, "", None)?;
            format!("<img src=\"{uri}\" />")
        };
        self.cells.insert(path.clone(), s.clone());
        Some(s)
    }
    /// 工作表内的 OMML、OLE 和预览图按优先级合并，重复预览只在锚点和图像均相同时消除。
    fn assets(&mut self, pkg: &Package<'_>, sheet: &Sheet) -> Result<Visuals> {
        let mut out = Visuals::default();
        let part = Part::load(pkg, &sheet.part, false)?;
        let shapes = Drawing::load(pkg, &part, sheet, &mut out)?;
        let xml = pkg.xml(&sheet.part, MAX_PART)?;
        let doc = opc::parse(&xml)?;
        let mut suppressed = HashSet::new();
        let mut previews = vec![];
        for (idx, n) in doc
            .descendants()
            .filter(|n| n.name() == "oleObject")
            .enumerate()
        {
            let id = n.attr("progId").unwrap_or_else(|| n.attr_s("ProgID"));
            if !equation::equation_id(id) {
                continue;
            }
            let rel = opc::relation_id(n).and_then(|r| part.rel(r));
            let icon = n.attr_s("dvAspect").to_ascii_lowercase().contains("icon");
            let mut latex = None;
            if n.attr_s("link").is_empty()
                && let Some(r) =
                    rel.filter(|r| !r.external && r.kind.eq_ignore_ascii_case("oleobject"))
                && let Some(data) = member(pkg, &r.target)?
            {
                latex = self.native.decode(&data, id, icon)?;
            }
            let shape_id = n.attr_s("shapeId");
            let shape = shapes.ids.get(shape_id);
            let prop = n.child("objectPr");
            let pos = prop
                .and_then(|p| p.child("anchor"))
                .and_then(drawing::anchor)
                .or_else(|| shape.and_then(|s| s.0))
                .unwrap_or(END);
            let preview = prop
                .and_then(opc::relation_id)
                .and_then(|id| part.path(id))
                .or_else(|| shape.and_then(|s| s.1.as_deref()));
            let mut uri = None;
            if let Some(path) = preview
                && let Some(data) = member(pkg, path)?
            {
                if latex.is_none() && !icon {
                    latex = self.image.probe(&data, path, "").latex
                }
                uri = self.image.preview(&data, path, "", None);
                if let Some(value) = &uri
                    && pos != END
                {
                    suppressed.insert((pos, Sha256::digest(value.as_bytes())));
                }
            }
            if shapes.math_ids.contains(shape_id) {
                continue;
            }
            if let Some(tex) = latex {
                out.equation(pos, 20000 + idx, tex, false)
            } else if let Some(uri) = uri {
                previews.push((pos, idx, uri))
            }
        }
        let mut seen = HashSet::new();
        for (idx, (pos, path)) in shapes.images.into_iter().enumerate() {
            let Some(data) = member(pkg, &path)? else {
                continue;
            };
            if !seen.insert((pos, Sha256::digest(&data))) {
                continue;
            }
            let latex = self.image.probe(&data, &path, "").latex;
            let uri = self.image.preview(&data, &path, "", None);
            if uri
                .as_ref()
                .is_some_and(|u| suppressed.contains(&(pos, Sha256::digest(u.as_bytes()))))
            {
                continue;
            }
            if let Some(tex) = latex {
                out.equation(pos, 25000 + idx, tex, true)
            } else if let Some(uri) = uri {
                out.image(pos, None, uri)
            }
        }
        for (pos, idx, uri) in previews {
            out.image(pos, Some(20000 + idx), uri)
        }
        for (&pos, cell) in &sheet.cells {
            if let Some(value) = cell.value.as_deref().filter(|s| s.contains("DISPIMG"))
                && let Some(media) = self.dispimg(pkg, value)
            {
                out.media.entry(pos).or_default().insert(0, media)
            }
        }
        Ok(out)
    }
}
