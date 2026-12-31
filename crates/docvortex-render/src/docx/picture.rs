//! 将图片作为 DrawingML 部件内嵌。仅已通过来源校验的 SVG 可以附加到 PNG 兼容图。
use super::{Rendered, Renderer, WIDTH_EMU, inline::paragraph};
use crate::{
    RenderFormat,
    raster::{self, Prepared},
    xml::escape,
};
use docvortex_common::unicode::is_space;
use docvortex_schema::{BBox, Block, InlineSpan, validate_remote_image_url};
use std::io::Cursor;
pub(super) const CENTER: &str = r#"<w:jc w:val="center"/>"#;

/// 读取 PNG 实际像素和 pHYs，SVG 的逻辑尺寸只用于控制允许的最大显示宽度。
fn native_size(image: &Prepared) -> Result<(u32, u32, f64, f64), String> {
    if image.ext == "png" {
        let mut decoder = png::Decoder::new(Cursor::new(&image.data));
        decoder.set_ignore_text_chunk(true);
        decoder.set_ignore_iccp_chunk(true);
        let reader = decoder.read_info().map_err(|e| e.to_string())?;
        let info = reader.info();
        let density = info.pixel_dims.filter(|d| d.unit == png::Unit::Meter);
        let dpi = |n: u32| (f64::from(n) * 0.0254).round_ties_even().max(1.);
        let (x, y) = density.map_or((72., 72.), |d| (dpi(d.xppu), dpi(d.yppu)));
        return Ok((info.width, info.height, x, y));
    }
    Ok((image.width, image.height, 72., 72.))
}
/// 依据可用版心和相对边框决定宽度，超高图片按高度再次等比缩放。
fn dimensions(
    image: &Prepared,
    bbox: Option<BBox>,
    max: usize,
) -> std::result::Result<(usize, usize), String> {
    let height_limit = 257. * 36000.;
    let w = f64::from(image.width.max(1));
    let h = f64::from(image.height.max(1));
    let mut width = bbox
        .map_or(w * 9525., |b| max as f64 * (b[2] - b[0]).clamp(0., 1.))
        .round_ties_even()
        .clamp(max.min(180_000) as f64, max as f64);
    if (width * h / w).round_ties_even() > height_limit {
        width = (height_limit * w / h).round_ties_even();
    }
    let width = width.max(1.);
    let (px, py, dx, dy) = native_size(image)?;
    // Word 先把原生物理尺寸截断到整数 EMU，再用同一倍率计算另一边。
    let native = |n: u32, dpi: f64| (f64::from(n) / dpi * 914400.).trunc().max(1.);
    let height = native(py, dy) * (width / native(px, dx));
    Ok((width as usize, height.round_ties_even().max(1.) as usize))
}

impl Renderer<'_> {
    /// 网络资源一律只保留可点击描述，不请求远端。
    fn remote(&mut self, url: &str, label: &str) -> String {
        let label = if label.is_empty() {
            "remote image"
        } else {
            label
        };
        self.inline(
            &[InlineSpan::Hyperlink {
                url: url.into(),
                content: vec![InlineSpan::text(label)],
            }],
            false,
        )
    }
    /// 顶层图片使用单独居中段落，远程链接使用普通文字段。
    pub(super) fn block_image(&mut self, b: &Block, alt: &str) -> Rendered {
        if b.image_path.is_none()
            && b.image_base64.is_none()
            && let Some(url) = b.image_url.as_deref()
        {
            return Ok(paragraph("", "", &self.remote(url, alt)));
        }
        let image = raster::block(b, self.sources, RenderFormat::Docx)?;
        Ok(paragraph(
            "",
            CENTER,
            &self.picture(image, b.bbox, alt, None)?,
        ))
    }
    /// 单元格中只有实际绘图才触发段落居中。解析失败由整个表格执行回滚。
    pub(super) fn html_image(
        &mut self,
        source: &str,
        alt: &str,
        max: usize,
        center: &mut bool,
    ) -> Rendered {
        if let Ok(url) = validate_remote_image_url(source) {
            return Ok(self.remote(url, alt.trim_matches(is_space)));
        }
        let image = raster::html(source, self.sources, RenderFormat::Docx)?;
        *center = true;
        self.picture(
            image,
            None,
            if alt.is_empty() { "table image" } else { alt },
            Some(max),
        )
    }
    /// 按实际媒体类型生成图片引用，原生 SVG 与位图回退使用独立关系。
    fn picture(
        &mut self,
        image: Prepared,
        bbox: Option<BBox>,
        alt: &str,
        cell_width: Option<usize>,
    ) -> Rendered {
        let (max, distances) = match cell_width {
            Some(width) => (width.min(WIDTH_EMU), r#" distL="0" distR="0""#),
            None => (WIDTH_EMU, ""),
        };
        let (cx, cy) = dimensions(&image, bbox, max)?;
        let ext = image.ext;
        let id = self.package.picture(image.data, ext);
        let blip = if let Some(svg) = image.svg {
            let svg_id = self.package.picture(svg.into(), "svg");
            format!(
                r#"<a:blip r:embed="rId{id}"><a:extLst><a:ext uri="{{96DAC541-7B7A-43D3-8B79-37D633B846F1}}"><asvg:svgBlip xmlns:asvg="http://schemas.microsoft.com/office/drawing/2016/SVG/main" r:embed="rId{svg_id}"/></a:ext></a:extLst></a:blip>"#
            )
        } else {
            format!(r#"<a:blip r:embed="rId{id}"/>"#)
        };
        let desc: String = alt
            .split(is_space)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(2048)
            .collect();
        let descr = if desc.is_empty() {
            String::new()
        } else {
            format!(r#" descr="{}""#, escape(&desc, true))
        };
        self.package.pictures += 1;
        let ordinal = self.package.pictures;
        Ok(format!(
            concat!(
                r#"<w:r><w:drawing><wp:inline{6} xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">"#,
                r#"<wp:extent cx="{0}" cy="{1}"/><wp:docPr id="{2}" name="Picture {2}"{3}/><wp:cNvGraphicFramePr><a:graphicFrameLocks noChangeAspect="1"/></wp:cNvGraphicFramePr>"#,
                r#"<a:graphic><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic><pic:nvPicPr><pic:cNvPr id="0" name="image.{4}"/><pic:cNvPicPr/></pic:nvPicPr>"#,
                r#"<pic:blipFill>{5}<a:stretch><a:fillRect/></a:stretch></pic:blipFill><pic:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="{0}" cy="{1}"/></a:xfrm><a:prstGeom prst="rect"/></pic:spPr>"#,
                "</pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r>"
            ),
            cx, cy, ordinal, descr, ext, blip, distances
        ))
    }
}
