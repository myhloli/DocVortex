//! 整页原生证据收集。页面关闭后只保存已归一化的数据，不在分析阶段重读原始字形。
use super::*;
use docvortex_pdf::{Orientation, PdfDocument, PdfDrawingLine, PdfPageObjects, PdfPathInfo};
use tagged::TaggedAnalysis;
mod glyph;
pub(crate) mod local;
pub(crate) mod panel;
pub(crate) mod raster;
#[derive(Clone)]
pub(crate) struct Snapshot {
    pub geometry: PdfPageTextGeometry,
    pub paths: Vec<PdfPathInfo>,
    pub drawings: Vec<PdfDrawingLine>,
    pub trusted: Vec<Box4>,
    pub objects: PdfPageObjects,
    pub owned: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Continuation {
    pub page_index: usize,
    pub angle: i32,
    pub positions: Vec<f64>,
    pub tolerance: f64,
}
#[derive(Default, Clone)]
pub(crate) struct Roles {
    pub members: Vec<(Box4, std::collections::BTreeSet<usize>)>,
    pub paths: Vec<(Box4, std::collections::BTreeSet<usize>)>,
    pub retained: Vec<Box4>,
    pub publications: Vec<Box4>,
    pub previous: Option<Continuation>,
    pub diagnostics: bool,
}
#[derive(Clone)]
pub(crate) struct Source {
    pub roles: Roles,
    pub size: Size,
    pub page_index: usize,
    pub snap: Snapshot,
    pub chars: Vec<Char>,
    pub lines: Vec<Item>,
    pub drawings: Vec<PdfDrawingLine>,
    pub summary: (usize, usize, usize),
    pub raster: raster::Raster,
    pub images: Vec<Box4>,
    pub styles: Vec<PdfTextStyleLine>,
    pub links: Vec<PdfTextLinkLine>,
    pub spaces: Vec<PdfTextSpacingLine>,
    pub reference_header: bool,
}
/// 按实际方向生成可参与后续几何计算的轴线。
pub(crate) fn axis(bbox: Box4, width: f64, orientation: Orientation) -> PdfDrawingLine {
    let [l, t, r, b] = bbox;
    let (start, end) = match orientation {
        Orientation::Horizontal => ([l, (t + b) * 0.5], [r, (t + b) * 0.5]),
        Orientation::Vertical => ([(l + r) * 0.5, t], [(l + r) * 0.5, b]),
    };
    PdfDrawingLine {
        bbox,
        width: width.max(0.),
        orientation,
        start,
        end,
    }
}
/// 对保留的原字符先做方向筛选，重印导致的冗余字符剔除后只重建一次行。
fn text_lines(snap: &Snapshot, size: Size, rot: i32) -> Result<(Vec<Char>, Vec<Item>)> {
    let mut chars = lines::direction::filter(&snap.geometry.chars, rot);
    let angles = &[0., 90., 270.];
    let mut items = lines::build(&chars, size, rot, angles, true)?;
    if let Some(v) = local::dedup(&chars, &items) {
        chars = std::borrow::Cow::Owned(v);
        items = lines::build(&chars, size, rot, angles, false)?;
    }
    panel::markers(&mut items, &snap.paths, size)?;
    local::restore(&mut items);
    Ok((chars.into_owned(), items))
}
/// 先保存紧间距证据，再将独立装饰行转换为横竖线，最后按保留行提取样式和链接。
pub(crate) fn read(
    doc: &PdfDocument,
    n: usize,
    tag: Option<&TaggedAnalysis>,
    repair: Option<&mut repair::Context<'_>>,
) -> Result<Source> {
    let index = tag.map_or(n, |p| p.original_page(n));
    let page = doc.page(index).map_err(|e| invalid(e.to_string()))?;
    let s = page.get_snapshot(true)?;
    let size = s.page_size;
    let vectors = s.vector_geometry();
    let mut snap = Snapshot {
        geometry: s.text_geometry(),
        paths: vectors.path_infos.clone(),
        drawings: vectors.drawing_lines.clone(),
        trusted: vec![],
        objects: page.get_page_objects()?,
        owned: true,
    };
    let reference_header = tag.is_some_and(|p| p.subtract(n, &mut snap));
    let (mut chars, mut lines) = text_lines(&snap, size, s.rotation)?;
    if let Some(repair) = repair
        && !lines.is_empty()
        && !s.unicode_map_error_indices().is_empty()
        && repair.apply(
            &mut lines,
            &mut chars,
            &mut snap.geometry,
            n,
            size,
            s.unicode_map_error_indices(),
        )?
    {
        snap.owned = false;
    }
    local::hanging(&mut lines);
    let g = &snap.geometry;
    let before = snap.owned.then(|| {
        spacing::boundaries(&g.chars, Some(g))
            .0
            .into_iter()
            .map(|i| g.chars[i].char_idx)
            .collect::<HashSet<_>>()
    });
    let spaces = prepare_spacing_lines(&lines, before.as_ref());
    let mut drawings = snap
        .drawings
        .iter()
        .filter_map(|d| {
            Some(axis(
                geo::normalize(Some(d.bbox), true)?,
                d.width,
                d.orientation,
            ))
        })
        .collect::<Vec<_>>();
    let mut ems = lines
        .iter()
        .map(|l| l.em_height)
        .filter(|&h| h > 0.)
        .collect::<Vec<_>>();
    if !ems.is_empty() {
        let mid = ems.len() / 2;
        let em = *ems.select_nth_unstable_by(mid, f64::total_cmp).1;
        drawings.extend(snap.objects.image_infos.iter().filter_map(|v| {
            let [l, t, r, b] = v.bbox;
            (r - l >= 2. * em && b > t && b - t <= 0.1 * em)
                .then(|| axis(v.bbox, b - t, Orientation::Horizontal))
        }));
    }
    lines.retain(|l| {
        if let Some(rule) = local::rule(l, size) {
            drawings.push(rule);
            false
        } else {
            true
        }
    });
    let mut styles = inline::detection::styles(&lines, &drawings)?;
    if tag.is_none() {
        styles.extend(glyph::styles(doc, index, &lines, g)?)
    }
    let links = inline::detection::links(&lines, s.link_annotations());
    let summary = (
        snap.drawings.len(),
        snap.paths
            .iter()
            .filter(|p| p.fill_visible || p.stroke_visible)
            .count(),
        snap.paths.len(),
    );
    Ok(Source {
        roles: Default::default(),
        size,
        page_index: n,
        snap,
        chars,
        lines,
        drawings,
        summary,
        images: vec![],
        raster: Default::default(),
        styles,
        links,
        spaces,
        reference_header,
    })
}
mod noise;
/// 文档图像归属确定后才可排除正文中的浅色噪声；残余页没有独立的整页取色入口。
pub(crate) fn finish(
    doc: &PdfDocument,
    s: &mut Source,
    residual: bool,
    observe: impl FnMut(&'static str, &[Box4]),
) -> Result<Vec<Box4>> {
    let boxes = graphics::detect(s, observe);
    if !residual {
        noise::exclude(doc, s, &boxes)?;
    }
    graphics::descriptions(s);
    Ok(boxes)
}
