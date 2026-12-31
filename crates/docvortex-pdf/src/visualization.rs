//! 对原件的内容流追加独立图形状态和布局标签，保留原目录、注释、表单外观与旋转。
use super::*;
use crate::unicode::{ObjectReader, entry};
use docvortex_schema::{Block, BlockContent, BlockType, PageInfo};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
    path::Path,
};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LayoutRegion {
    pub page_idx: usize,
    pub block_index: usize,
    pub child_path: Vec<usize>,
    pub bbox: Box4,
    #[serde(rename = "type")]
    pub kind: BlockType,
    pub index: Option<usize>,
    #[serde(serialize_with = "rgb")]
    pub color: [f64; 3],
}
/// 页面脚注首通道源于整数 RGB 值，其他颜色沿用浮点调色板。
fn rgb<S: serde::Serializer>(
    channels: &[f64; 3],
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    if *channels == color(BlockType::PageFootnote) {
        (0u8, channels[1], channels[2]).serialize(serializer)
    } else {
        channels.serialize(serializer)
    }
}
/// 颜色只按语义区分，标题、脚注和页面辅助块沿用原有调色板。
fn color(kind: BlockType) -> [f64; 3] {
    use BlockType::*;
    match kind {
        Text => [0.60, 0.05, 0.30],
        RefText => [0.45, 0.20, 0.65],
        DocTitle => [0.20, 0.20, 0.80],
        ParagraphTitle => [0.20, 0.40, 0.90],
        Equation => [0., 0.60, 0.10],
        List | Index => [0.10, 0.60, 0.35],
        ImageBody | ChartBody => [0.30, 0.85, 0.05],
        ImageCaption | ChartCaption => [0.10, 0.55, 0.90],
        ImageFootnote | ChartFootnote => [0.95, 0.45, 0.10],
        TableBody => [0.80, 0.80, 0.],
        TableCaption => [1., 0.85, 0.10],
        TableFootnote => [0.55, 0.90, 0.25],
        CodeBody | AlgorithmBody => [0.40, 0., 0.80],
        CodeCaption => [0.70, 0.35, 0.95],
        CodeFootnote => [0.85, 0.70, 0.95],
        PageFootnote => [0., 128. / 255., 128. / 255.],
        Header | Footer | PageNumber | AsideText => [158. / 255.; 3],
        _ => [0.90, 0.10, 0.10],
    }
}
/// 嵌套块编号与其在父块中的显示位置分别保留，视觉容器不再重复画框。
fn visit(
    block: &Block,
    page: usize,
    root: usize,
    path: &mut Vec<usize>,
    out: &mut Vec<LayoutRegion>,
) {
    if let Some(bbox) = block.bbox
        && block.kind.visual_parts().is_none()
    {
        out.push(LayoutRegion {
            page_idx: page,
            block_index: root,
            child_path: path.clone(),
            bbox,
            kind: block.kind,
            index: block.index,
            color: color(block.kind),
        })
    }
    if let BlockContent::Children(children) = &block.content {
        for (i, b) in children.iter().enumerate() {
            path.push(i);
            visit(b, page, root, path, out);
            path.pop();
        }
    }
}
/// 使用与 HTML 源映射相同的页号、顶层编号及子块路径。
pub fn collect_layout_regions(pages: &[PageInfo]) -> Result<Vec<LayoutRegion>> {
    let mut seen = HashSet::new();
    let mut regions = Vec::new();
    let mut path = Vec::new();
    for info in pages {
        if !seen.insert(info.page_idx) {
            return Err(invalid("pages must have unique page_idx values"));
        }
        for block in &info.blocks {
            visit(
                block,
                info.page_idx,
                block
                    .index
                    .ok_or_else(|| invalid("top-level block index is required"))?,
                &mut path,
                &mut regions,
            )
        }
    }
    Ok(regions)
}
/// 读取 PDF 原始坐标，允许页面边界含负偏移。
fn rect(doc: &Document, d: &Dictionary, key: &[u8]) -> Option<Box4> {
    let [a, b, c, e] = entry(doc, d, key)?.as_array().ok()?.as_slice() else {
        return None;
    };
    let number = |v: &Object| doc.dereference(v).ok()?.1.as_float_f64().ok();
    Some([number(a)?, number(b)?, number(c)?, number(e)?])
}
/// 限制标注层有效数字，与原画布坐标精度一致，不改变原页面内容流。
fn number(x: f64) -> String {
    if x.abs() < 1e-7 {
        return "0".into();
    }
    let digits = (6 - x.abs().log10().floor() as i32).clamp(0, 6) as usize;
    let mut v = format!("{x:.digits$}");
    if digits > 0 {
        while v.ends_with('0') {
            v.pop();
        }
        if v.ends_with('.') {
            v.pop();
        }
    }
    v
}
/// 拼接坐标、颜色和矩阵参数，PDF 数字不能使用科学计数法。
fn args<const N: usize>(v: [f64; N]) -> String {
    v.map(number).join(" ")
}
/// 内建 Helvetica 在类型名称、数字、空格和冒号下的字宽，单位为千分之一 em。
fn text_width(text: &str) -> f64 {
    text.bytes()
        .map(|b| match b {
            b'i' | b'j' | b'l' => 222,
            b'f' | b't' | b' ' | b':' => 278,
            b'r' | b'-' => 333,
            b'c' | b'k' | b's' | b'v' | b'x' | b'y' | b'z' => 500,
            b'm' => 833,
            b'w' => 722,
            _ => 556,
        })
        .sum::<u32>() as f64
        * 0.007
}
/// 将单位视觉框转换到合并后的有效原件框，不改变 PDF 本身的 Rotate 字段。
fn location([x, y, r, b]: Box4, [left, bottom, right, top]: Box4, angle: i64) -> Box4 {
    let [a, c, d, e] = match angle {
        90 => [y, x, b, r],
        180 => [1. - r, y, 1. - x, b],
        270 => [1. - b, 1. - r, 1. - y, 1. - x],
        _ => [x, 1. - b, r, 1. - y],
    };
    let (w, h) = (right - left, top - bottom);
    let (x, y) = (left + a * w, bottom + c * h);
    [
        x,
        y,
        (left + d * w - x).max(0.5),
        (bottom + e * h - y).max(0.5),
    ]
}
/// 标签保持视觉方向，紧跟对应块的上缘，只在页面边缘移动或缩放。
fn overlay(boxes: &[LayoutRegion], bounds: Box4, angle: i64, font: &str) -> Result<Vec<u8>> {
    let [l, b, r, t] = bounds;
    let (mut w, mut h) = (r - l, t - b);
    let matrix = match angle {
        0 => [1., 0., 0., 1., l, b],
        90 => [0., 1., -1., 0., r, b],
        180 => [-1., 0., 0., -1., r, t],
        270 => [0., -1., 1., 0., l, t],
        _ => {
            return Err(invalid(
                "PDF page rotation must be a multiple of 90 degrees",
            ));
        }
    };
    let mut s = format!("\nQ\nq\n{} re W n\n1 w\n", args([l, b, w, h]));
    for region in boxes {
        writeln!(
            s,
            "{} RG\nn {} re S",
            args(region.color),
            args(location(region.bbox, bounds, angle))
        )
        .unwrap()
    }
    writeln!(s, "q\n{} cm", args(matrix)).unwrap();
    if matches!(angle, 90 | 270) {
        std::mem::swap(&mut w, &mut h)
    }
    for region in boxes {
        let label = format!(
            "{}: {}",
            region.kind,
            region.index.map_or_else(|| "-".into(), |n| n.to_string())
        );
        let width = text_width(&label);
        let lw = (width + 2.).min(w);
        let x = (region.bbox[0] * w).min(w - lw).max(0.);
        let y = ((1. - region.bbox[1]) * h + 1.).min(h - 8.475).max(0.);
        let scale = 100. * ((lw - 2.).max(0.) / width).min(1.);
        writeln!(s,"1 1 1 rg\nn {} re f*\n{} rg\nBT 1 0 0 1 {} Tm /{font} 7 Tf 8.4 TL {} Tz ({label}) Tj ET",
            args([x,y,lw,8.475f64.min(h-y)]),args(region.color),args([x+1.,y+2.449]),number(scale)).unwrap();
    }
    s.push_str("Q\nQ\n");
    Ok(s.into_bytes())
}
/// 复制局部资源表后加入独立字体别名，避免更改共享资源和已有文字样式。
fn append(
    src: &mut ObjectReader,
    i: usize,
    regions: &[LayoutRegion],
    font: &mut Option<ObjectId>,
) -> Result<()> {
    let d = src
        .page_dictionary(i)
        .ok_or_else(|| invalid("Original PDF page object unavailable"))?;
    let doc = &mut src.doc;
    let page = src.page_ids[i];
    let Some(media) = rect(doc, &d, b"MediaBox") else {
        return Ok(());
    };
    let bounds =
        docvortex_core::geometry::intersection(media, rect(doc, &d, b"CropBox").unwrap_or(media));
    if !docvortex_core::geometry::nonempty(bounds) {
        return Ok(());
    }
    let angle = entry(doc, &d, b"Rotate")
        .and_then(|v| v.as_i64().ok())
        .unwrap_or(0)
        .rem_euclid(360);
    let mut resources = entry(doc, &d, b"Resources")
        .and_then(|o| o.as_dict().ok())
        .cloned()
        .unwrap_or_default();
    let mut fonts = entry(doc, &resources, b"Font")
        .and_then(|o| o.as_dict().ok())
        .cloned()
        .unwrap_or_default();
    let alias = (0..)
        .map(|i| format!("DVXLabel{i}"))
        .find(|name| !fonts.has(name.as_bytes()))
        .unwrap();
    let data = overlay(regions, bounds, angle, &alias)?;
    let font = font.get_or_insert_with(|| {
        doc.add_object(dictionary! {
            "Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica","Encoding"=>"WinAnsiEncoding"
        })
    });
    fonts.set(alias, *font);
    resources.set("Font", fonts);
    let mut contents = vec![Object::Reference(
        doc.add_object(Stream::new(Dictionary::new(), b"q\n".to_vec())),
    )];
    contents.extend(
        doc.get_page_contents(page)
            .into_iter()
            .map(Object::Reference),
    );
    contents.push(Object::Reference(
        doc.add_object(Stream::new(Dictionary::new(), data)),
    ));
    let page = doc
        .get_object_mut(page)
        .and_then(Object::as_dict_mut)
        .map_err(|e| invalid(e.to_string()))?;
    page.set("Resources", resources);
    page.set("Contents", contents);
    Ok(())
}
/// 在内存副本追加标注，抽页后的原页号必须由调用方明确映射。
pub fn render_layout_pdf(
    data: &[u8],
    pages: &[PageInfo],
    page_indices: Option<&[usize]>,
) -> Result<Vec<u8>> {
    let mut grouped = HashMap::<usize, Vec<_>>::new();
    for b in collect_layout_regions(pages)? {
        grouped.entry(b.page_idx).or_default().push(b)
    }
    let mut src = ObjectReader::new(data).ok_or_else(|| invalid("Invalid PDF document"))?;
    if page_indices.is_some_and(|v| v.len() != src.page_ids.len()) {
        return Err(invalid("page_indices length must match the PDF page count"));
    }
    if src.doc.trailer.has(b"Info")
        && entry(&src.doc, &src.doc.trailer, b"Info").is_none_or(|v| v.as_dict().is_err())
    {
        src.doc.trailer.remove(b"Info");
        log::warn!("Omitting unreadable PDF /Info metadata from layout copy");
    }
    let mut font = None;
    for i in 0..src.page_ids.len() {
        let original = page_indices.map_or(i, |ids| ids[i]);
        if let Some(boxes) = grouped.get(&original) {
            append(&mut src, i, boxes, &mut font)?
        }
    }
    let mut output = Vec::new();
    src.doc.save_to(&mut output)?;
    Ok(output)
}
impl PdfDocument {
    /// 按原件路径映射写出预览，复用原子写入与失败回滚逻辑。
    pub fn draw_layout_bbox(
        &self,
        pages: &[PageInfo],
        output: impl AsRef<Path>,
        indices: Option<&[usize]>,
    ) -> Result<()> {
        let data = render_layout_pdf(self.bytes(), pages, indices)?;
        docvortex_common::files::write_artifact(output.as_ref(), &data, &Default::default(), true)?;
        Ok(())
    }
}
