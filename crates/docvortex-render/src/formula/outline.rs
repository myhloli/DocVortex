//! 数学渲染器没有自带轮廓的字符，使用随包的数学字体生成真正路径。
use std::{fmt::Write, sync::LazyLock};
use ttf_parser::{Face, OutlineBuilder};
static FONTS: LazyLock<[Face<'static>; 2]> = LazyLock::new(|| {
    [
        Face::parse(
            include_bytes!("../../../../resources/pdf/STIXTwoMath-Regular.ttf"),
            0,
        )
        .expect("STIX Two Math"),
        Face::parse(
            include_bytes!("../../../../resources/pdf/DejaVuSans.ttf"),
            0,
        )
        .expect("DejaVu Sans"),
    ]
});
#[derive(Default)]
struct Path(String);
impl OutlineBuilder for Path {
    /// 移动至新轮廓起点。
    fn move_to(&mut self, x: f32, y: f32) {
        write!(self.0, "M{x} {y}").unwrap()
    }
    /// 写入直线段。
    fn line_to(&mut self, x: f32, y: f32) {
        write!(self.0, "L{x} {y}").unwrap()
    }
    /// 写入二次贝塞尔曲线，保留原始字体坐标。
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        write!(self.0, "Q{x1} {y1} {x} {y}").unwrap()
    }
    /// 写入三次贝塞尔曲线。
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        write!(self.0, "C{x1} {y1} {x2} {y2} {x} {y}").unwrap()
    }
    /// 闭合当前轮廓，保留内外环。
    fn close(&mut self) {
        self.0.push('Z')
    }
}
/// 只处理本库生成的内部 SVG 中带明确坐标和字号的文字，不接受外部文件。
pub(super) fn vectors(svg: String) -> Result<String, String> {
    if !svg.contains("<text") {
        return Ok(svg);
    }
    let doc = roxmltree::Document::parse(&svg).map_err(|e| e.to_string())?;
    let mut out = String::with_capacity(svg.len());
    let mut start = 0;
    for n in doc.descendants().filter(|n| n.has_tag_name("text")) {
        let coordinate = |k: &str| {
            n.attribute(k)
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|x| x.is_finite())
                .ok_or_else(|| format!("invalid math {k}"))
        };
        let mut x = coordinate("x")?;
        let y = coordinate("y")?;
        let size = coordinate("font-size")?;
        let fill =
            docvortex_common::assets::escape_html(n.attribute("fill").unwrap_or("black"), true);
        out.push_str(&svg[start..n.range().start]);
        start = n.range().end;
        for c in n.text().unwrap_or_default().chars() {
            if matches!(c, '\u{200b}' | '\u{2061}'..='\u{2064}' | '\u{fe0f}') {
                continue;
            }
            let Some((font, glyph)) = FONTS.iter().find_map(|f| f.glyph_index(c).map(|g| (f, g)))
            else {
                return Err(format!("missing formula glyph U+{:04X}", c as u32));
            };
            let scale = size / f64::from(font.units_per_em());
            let mut path = Path::default();
            if font.outline_glyph(glyph, &mut path).is_some() {
                write!(out,r#"<path fill="{fill}" transform="translate({x} {y}) scale({scale} -{scale})" d="{}"/>"#,path.0).unwrap();
            }
            x += f64::from(font.glyph_hor_advance(glyph).unwrap_or_default()) * scale;
            if out.len() > 24_000_000 {
                return Err("formula SVG exceeds limits".into());
            }
        }
    }
    out.push_str(&svg[start..]);
    Ok(out)
}
