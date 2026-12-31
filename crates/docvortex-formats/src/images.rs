//! 文档内嵌图片。不加载外部 URI 或系统字体。
use base64::Engine;
use docvortex_common::assets::{self, MAX_DECODED_RASTER_DIMENSION, MAX_DECODED_RASTER_PIXELS};
use regex::Regex;
use resvg::usvg;
use std::sync::LazyLock;

/// 按格式签名和字节限制进行校验后创建规范化内联图片。
pub fn image_uri(data: &[u8], mime: &str) -> Option<String> {
    let ext = mime.strip_prefix("image/")?;
    assets::validate_image_payload(data, ext).ok()?;
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(data)
    ))
}
/// 未声明图像格式时，文件名不作为签名替代。
pub fn raster_uri(data: &[u8]) -> Option<String> {
    ["jpeg", "png", "gif", "webp", "bmp", "tiff"]
        .iter()
        .find_map(|s| image_uri(data, &format!("image/{s}")))
}
/// 只用于识别需要严格 XML 检查的候选。
pub fn looks_svg(data: &[u8]) -> bool {
    let head = data[..4096.min(data.len())].trim_ascii_start();
    head.starts_with(b"<svg") || head.starts_with(b"<?xml") && head.windows(4).any(|s| s == b"<svg")
}
/// 将可直接换算的绝对长度按 96 dpi 转成像素。
fn px(s: &str) -> Option<f64> {
    static UNIT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^([0-9]*\.?[0-9]+)\s*(px|pt|pc|mm|cm|in|q)?$").unwrap());
    let m = UNIT.captures(s.trim())?;
    let factor = match m
        .get(2)
        .map_or("", |m| m.as_str())
        .to_ascii_lowercase()
        .as_str()
    {
        "pt" => 96. / 72.,
        "pc" => 16.,
        "mm" => 96. / 25.4,
        "cm" => 96. / 2.54,
        "in" => 96.,
        "q" => 96. / 101.6,
        _ => 1.,
    };
    Some(m[1].parse::<f64>().ok()? * factor)
}
/// 优先采用宽高属性，其次使用视框。无固有尺寸时交由渲染树决定。
fn intrinsic(root: roxmltree::Node<'_, '_>) -> Option<[f64; 2]> {
    if let Some(w) = root.attribute("width").and_then(px)
        && let Some(h) = root.attribute("height").and_then(px)
        && w > 0.
        && h > 0.
    {
        return Some([w, h]);
    }
    let v = root.attribute("viewBox")?.replace(',', " ");
    let mut parts = v.split_whitespace();
    let w = parts.nth(2)?.parse::<f64>().ok()?;
    let h = parts.next()?.parse::<f64>().ok()?;
    (parts.next().is_none() && w > 0. && h > 0.).then_some([w, h])
}
/// 同时应用长边下限、解码长边上限和总像素上限。
fn fit(size: [f64; 2], enlarge: bool) -> Option<[u32; 2]> {
    if !size.iter().all(|d| d.is_finite() && *d > 0.) {
        return None;
    }
    let mut size = size.map(|n| n.round_ties_even().max(1.));
    let edge = size[0].max(size[1]);
    if enlarge && edge < 512. {
        size = size.map(|n| (n * 512. / edge).round_ties_even().max(1.))
    }
    let factor = 1f64
        .min(MAX_DECODED_RASTER_DIMENSION as f64 / size[0].max(size[1]))
        .min((MAX_DECODED_RASTER_PIXELS as f64 / (size[0] * size[1])).sqrt());
    Some(size.map(|n| (n * factor).round_ties_even().max(1.) as u32))
}
/// 使用与固定参照相同的 resvg 和 PNG 编码器，外部 href 一律拒绝，透明空图交给上层回退。
pub fn svg_uri(data: &[u8], hint: Option<[u32; 2]>) -> Option<String> {
    assets::validate_image_payload(data, "svg").ok()?;
    let markup = assets::xml_text(data).ok()?;
    let doc = roxmltree::Document::parse(&markup).ok()?;
    let root = doc.root_element();
    let mut options = usvg::Options::default();
    options.image_href_resolver.resolve_string = Box::new(|_, _| None);
    let tree = usvg::Tree::from_str(&markup, &options).ok()?;
    let source = tree.size().to_int_size();
    let [w, h] = if let Some(size) = hint.filter(|v| !v.contains(&0)) {
        fit(size.map(f64::from), false)?
    } else if let Some(size) = intrinsic(root) {
        fit(size, true)?
    } else {
        fit([source.width() as f64, source.height() as f64], false)?
    };
    // 与参照端一致，按取整后的固有像素尺寸缩放到画框内，不能分别拉伸两个轴。
    let dest = source.scale_to(tiny_skia::IntSize::from_wh(w, h)?);
    let (w, h) = (dest.width(), dest.height());
    let mut pix = tiny_skia::Pixmap::new(w, h)?;
    let transform = tiny_skia::Transform::from_scale(
        w as f32 / source.width() as f32,
        h as f32 / source.height() as f32,
    );
    resvg::render(&tree, transform, &mut pix.as_mut());
    if pix.pixels().iter().all(|v| v.alpha() == 0) {
        return None;
    }
    image_uri(&pix.encode_png().ok()?, "image/png")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    /// 画框长宽比与 SVG 略有差别时，仍以等比缩放并取整后的固有尺寸为准。
    fn svg_in_frame() {
        let raw=br#"<svg xmlns="http://www.w3.org/2000/svg" width="118" height="30"><rect width="118" height="30" fill="red"/></svg>"#;
        let uri = svg_uri(raw, Some([565, 141])).unwrap();
        let data = base64::engine::general_purpose::STANDARD
            .decode(uri.split_once(',').unwrap().1)
            .unwrap();
        let img = tiny_skia::Pixmap::decode_png(&data).unwrap();
        assert_eq!((img.width(), img.height()), (555, 141));
    }
}
