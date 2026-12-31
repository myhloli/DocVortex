//! 页面压缩后保留的跨页判定材料。仅异常几何、待恢复文字和图形区域保留原始字形。
use super::*;
#[derive(Default)]
pub(crate) struct Prepared {
    pub size: Size,
    pub layout: Option<diagnostics::Page>,
    pub expansion: Option<(Box<Prepared>, Vec<Box4>)>,
    pub lines: Vec<Item>,
    pub tables: Vec<Box4>,
    pub drawings: Vec<PdfDrawingLine>,
    pub fixed: Vec<Value>,
    pub backdrops: Vec<backdrop::Backdrop>,
    pub filled: Vec<graphics::filled::Region>,
    pub captions: Vec<(Box4, (Box4, String))>,
    pub bullets: Vec<PdfPathInfo>,
    pub terminal: terminal::Rows,
    pub use_canonical: bool,
    pub canonical: Vec<Item>,
    pub groups: Vec<BTreeSet<i64>>,
    pub references: Vec<Box4>,
    pub numbered: bool,
    pub bracketed: bool,
    pub scripts: Vec<PdfTextScriptLine>,
    pub candidates: Vec<Item>,
    pub ink: Vec<Box4>,
    pub crops: Option<formula::ink::Crops>,
    pub branches: Option<formula::ink::Branches>,
    pub table_body: Vec<Item>,
    pub reference_heading: bool,
    pub running_reference: bool,
    pub preserve: bool,
    pub seams: script::Seams,
    pub styles: Vec<PdfTextStyleLine>,
    pub links: Vec<PdfTextLinkLine>,
    pub spaces: Vec<PdfTextSpacingLine>,
}
impl Prepared {
    /// 只对已经认领并保留到本页的图像建立辅助文字屏障。
    pub fn images(&self) -> Vec<Box4> {
        self.fixed
            .iter()
            .filter(|v| v["type"] == "image")
            .map(graphics::bbox)
            .collect()
    }
    /// 在压缩后的正文行中再次核实脚注，保留字符级检测时已经确认的组。
    pub(super) fn auxiliary(&mut self) {
        let images = self.images();
        notes::aside(&mut self.lines, self.size);
        notes::image(
            &mut self.lines,
            &images,
            &self.tables,
            &self.drawings,
            self.size,
            None,
        );
        self.groups.extend(notes::classify(
            &mut self.lines,
            &self.tables,
            &self.drawings,
            self.size,
            &images,
            &[],
        ));
    }
}
