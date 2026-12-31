//! 图片签名与内嵌数据的边界检查。SVG 在解析时禁用 DTD。
use base64::{
    Engine, alphabet,
    engine::{GeneralPurpose, GeneralPurposeConfig},
};
use docvortex_schema::{Result, invalid};
use std::borrow::Cow;
pub const MAX_IMAGE_PAYLOAD_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_GENERATED_SVG_BYTES: usize = MAX_IMAGE_PAYLOAD_BYTES;
pub const MAX_RASTER_IMAGE_BYTES: usize = MAX_IMAGE_PAYLOAD_BYTES;
pub const MAX_IMAGE_DATA_URI_BYTES: usize =
    "data:image/svg+xml;base64,".len() + MAX_IMAGE_PAYLOAD_BYTES.div_ceil(3) * 4;
pub const MAX_DECODED_RASTER_DIMENSION: u32 = 8192;
pub const MAX_DECODED_RASTER_PIXELS: u64 = 16_000_000;
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
const DECODER: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

/// 扩展名统一使用 jpg、tiff 和 svg，去掉 MIME 的结构后缀。
pub fn normalize_image_extension(fmt: &str) -> String {
    let name = fmt
        .split('+')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match name.as_str() {
        "jpeg" => "jpg".into(),
        "tif" => "tiff".into(),
        _ => name,
    }
}

/// 在实际分配位图之前检查单边和总像素。
pub fn validate_decoded_raster_size(width: u32, height: u32) -> Result<()> {
    if width == 0
        || height == 0
        || width.max(height) > MAX_DECODED_RASTER_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_DECODED_RASTER_PIXELS
    {
        return Err(invalid(format!(
            "Decoded raster image exceeds limits: {width}x{height}; max_dimension={MAX_DECODED_RASTER_DIMENSION}, max_pixels={MAX_DECODED_RASTER_PIXELS}"
        )));
    }
    Ok(())
}

/// 区分非法字母与错误填充，保留旧接口的异常粒度。
fn base64_alphabet(text: &str) -> bool {
    let body = text.trim_end_matches('=');
    text.len() - body.len() <= 2
        && body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
}

/// 根据 MIME、编码长度与实际文件头严格解析 data URI。
pub fn parse_image_data_uri_strict(uri: &str) -> Result<(Vec<u8>, String)> {
    parse_image_data_uri_limited(uri, MAX_GENERATED_SVG_BYTES, MAX_RASTER_IMAGE_BYTES)
}
/// 允许宿主按请求收紧字节预算，先检查编码长度，解码后再按真实大小复核。
pub fn parse_image_data_uri_limited(
    uri: &str,
    svg_limit: usize,
    raster_limit: usize,
) -> Result<(Vec<u8>, String)> {
    if uri.len() > MAX_IMAGE_DATA_URI_BYTES {
        return Err(invalid("Image data URI exceeds its byte limit"));
    }
    let (subtype, payload) = uri
        .strip_prefix("data:image/")
        .and_then(|s| s.split_once(";base64,"))
        .filter(|(s, data)| !s.is_empty() && !s.contains(';') && base64_alphabet(data))
        .ok_or_else(|| invalid("Invalid image data URI"))?;
    let mime = subtype.to_ascii_lowercase();
    let ext = normalize_image_extension(&mime);
    let limit = if ext == "svg" {
        svg_limit.min(MAX_GENERATED_SVG_BYTES)
    } else {
        raster_limit.min(MAX_RASTER_IMAGE_BYTES)
    };
    if payload.len() > limit.div_ceil(3) * 4 {
        let kind = if ext == "svg" { "SVG" } else { "Raster" };
        return Err(invalid(format!(
            "{kind} image payload exceeds its byte limit"
        )));
    }
    if mime.starts_with('.')
        || (ext == "svg" && mime != "svg+xml")
        || (ext == "tiff" && mime != "tiff")
    {
        return Err(invalid(format!("Unsupported image MIME subtype: {mime}")));
    }
    let bytes = DECODER
        .decode(payload)
        .map_err(|_| invalid("Invalid base64 image payload"))?;
    if bytes.len() > limit {
        let kind = if ext == "svg" { "SVG" } else { "Raster" };
        return Err(invalid(format!(
            "{kind} image payload exceeds its byte limit"
        )));
    }
    validate_image_payload(&bytes, &ext)?;
    Ok((bytes, ext))
}

/// 解码 XML 常用的 UTF-8 与 UTF-16 形式，不允许替换非法序列。
pub fn xml_text(data: &[u8]) -> Result<Cow<'_, str>> {
    use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
    let (encoding, offset) = Encoding::for_bom(data).unwrap_or_else(|| {
        let enc = if data.starts_with(b"<\0") {
            UTF_16LE
        } else if data.starts_with(b"\0<") {
            UTF_16BE
        } else {
            UTF_8
        };
        (enc, 0)
    });
    encoding
        .decode_without_bom_handling_and_without_replacement(&data[offset..])
        .ok_or_else(|| invalid("Invalid XML encoding"))
}

/// 解析器在处理实体之前拒绝文档类型，并要求实际根元素名为 svg。
fn svg_root(text: &str) -> Result<roxmltree::Document<'_>> {
    let doc = roxmltree::Document::parse(text).map_err(|e| match e {
        roxmltree::Error::DtdDetected => {
            invalid("Generated SVG must not contain a DTD or entity declaration")
        }
        _ => invalid("Invalid SVG image payload"),
    })?;
    if !doc
        .root_element()
        .tag_name()
        .name()
        .eq_ignore_ascii_case("svg")
    {
        return Err(invalid(
            "Image signature does not match MIME subtype: svg+xml",
        ));
    }
    Ok(doc)
}

/// 验证已有载荷长度和签名，不改变编码、透明度或 EXIF 方向。
pub fn validate_image_payload(data: &[u8], extension: &str) -> Result<()> {
    let ext = normalize_image_extension(extension.trim_start_matches('.'));
    if data.is_empty() {
        return Err(invalid("Image payload must not be empty"));
    }
    if data.len() > MAX_IMAGE_PAYLOAD_BYTES {
        let kind = if ext == "svg" { "SVG" } else { "Raster" };
        return Err(invalid(format!(
            "{kind} image payload exceeds its byte limit"
        )));
    }
    let ok = match ext.as_str() {
        "svg" => {
            let text = xml_text(data).map_err(|_| invalid("Invalid SVG image payload"))?;
            svg_root(&text)?;
            true
        }
        "png" => data.starts_with(PNG),
        "jpg" => data.starts_with(b"\xff\xd8\xff"),
        "gif" => data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a"),
        "webp" => data.starts_with(b"RIFF") && data.get(8..12) == Some(b"WEBP".as_slice()),
        "bmp" => data.starts_with(b"BM"),
        "tiff" => data.starts_with(b"II*\0") || data.starts_with(b"MM\0*"),
        _ => return Err(invalid(format!("Unsupported image MIME subtype: {ext}"))),
    };
    if !ok {
        return Err(invalid(format!(
            "Image signature does not match MIME subtype: {ext}"
        )));
    }
    Ok(())
}

/// 验证图元库交付给消费者的内嵌 PNG，不接受其他数据协议。
fn png_source(value: &str) -> Result<Vec<u8>> {
    let raw = value
        .strip_prefix("data:image/png;base64,")
        .filter(|v| base64_alphabet(v))
        .ok_or_else(|| invalid("Generated SVG image href must contain a PNG data URI"))?;
    let data = DECODER
        .decode(raw)
        .map_err(|_| invalid("Generated SVG contains invalid PNG base64"))?;
    if !data.starts_with(PNG) {
        return Err(invalid("Generated SVG fallback does not contain a PNG"));
    }
    Ok(data)
}

/// 只接受图元库公开 SVG 子集中的静态属性，不解析或执行绘制操作。
fn svg_attribute(tag: &str, name: &str, value: &str) -> Result<()> {
    use regex::Regex;
    use std::sync::LazyLock;
    static CLIP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^url\(#metafile-render-clip-\d+\)$").unwrap());
    static TRANSFORM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:matrix|rotate)\([0-9eE+.,\- ]+\)$").unwrap());
    static PATH: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[MmLlCcZz0-9eE+.,\- ]*$").unwrap());
    let allowed = match tag {
        "svg" => matches!(
            name,
            "width" | "height" | "viewBox" | "data-metafile-render"
        ),
        "metadata" => matches!(name, "id" | "data-mime"),
        "clipPath" => name == "id",
        "path" => matches!(
            name,
            "d" | "fill"
                | "fill-rule"
                | "fill-opacity"
                | "opacity"
                | "stroke"
                | "stroke-width"
                | "stroke-linecap"
                | "stroke-linejoin"
                | "stroke-miterlimit"
                | "stroke-opacity"
                | "stroke-dasharray"
        ),
        "g" => name == "clip-path",
        "image" => matches!(name, "width" | "height" | "transform" | "href"),
        "text" => matches!(
            name,
            "x" | "y"
                | "fill"
                | "opacity"
                | "font-family"
                | "font-size"
                | "font-weight"
                | "font-style"
                | "text-anchor"
                | "dominant-baseline"
                | "text-decoration"
                | "transform"
        ),
        "rect" => matches!(name, "x" | "y" | "width" | "height" | "fill" | "opacity"),
        _ => false,
    };
    if !allowed || value.contains('\0') {
        return Err(invalid(format!(
            "Generated SVG contains an unsafe attribute: {tag}.{name}"
        )));
    }
    let folded = value.trim().to_ascii_lowercase();
    if folded.contains("javascript:")
        || folded.contains("data:text")
        || (folded.contains("url(") && name != "clip-path")
    {
        return Err(invalid(format!(
            "Generated SVG contains an unsafe attribute value: {tag}.{name}"
        )));
    }
    match name {
        "href" => {
            png_source(value)?;
        }
        "clip-path" if !CLIP.is_match(value) => {
            return Err(invalid(
                "Generated SVG clip-path must reference a local metafile-render clip",
            ));
        }
        "transform" if !TRANSFORM.is_match(value) => {
            return Err(invalid(
                "Generated SVG transform is outside the supported subset",
            ));
        }
        "d" if !PATH.is_match(value) => {
            return Err(invalid(
                "Generated SVG path data is outside the supported subset",
            ));
        }
        _ => {}
    }
    Ok(())
}

/// 供离线导出使用。核实图元生成标记、图像尺寸、静态内容和唯一后备图。
pub fn extract_generated_svg_fallback(data: &[u8]) -> Result<(Vec<u8>, u32, u32)> {
    const NS: &str = "http://www.w3.org/2000/svg";
    if data.is_empty() {
        return Err(invalid(
            "Generated SVG payload is empty or exceeds its byte limit",
        ));
    }
    if data.len() > MAX_GENERATED_SVG_BYTES {
        return Err(invalid("SVG image payload exceeds its byte limit"));
    }
    let text = xml_text(data).map_err(|_| invalid("Invalid SVG image payload"))?;
    let doc = svg_root(&text)?;
    let root = doc.root_element();
    if !root.has_tag_name((NS, "svg")) || root.attribute("data-metafile-render") != Some("wmf-emf")
    {
        return Err(invalid(
            "SVG is not marked as a metafile-render generated image",
        ));
    }
    let dimension = |key| {
        root.attribute(key)
            .unwrap_or("")
            .trim()
            .parse::<i64>()
            .map_err(|_| invalid("Generated SVG dimensions must be integers"))
    };
    let width = dimension("width")?;
    let height = dimension("height")?;
    if !(1..=8192).contains(&width)
        || !(1..=8192).contains(&height)
        || root.attribute("viewBox") != Some(format!("0 0 {width} {height}").as_str())
    {
        return Err(invalid(
            "Generated SVG dimensions or viewBox are outside the supported bounds",
        ));
    }
    let mut fallback = None;
    for (i, node) in root
        .descendants()
        .filter(roxmltree::Node::is_element)
        .enumerate()
    {
        if i >= 100_000 {
            return Err(invalid("Generated SVG exceeds its node limit"));
        }
        if node.tag_name().namespace() != Some(NS) {
            return Err(invalid("Generated SVG contains a foreign namespace"));
        }
        let tag = node.tag_name().name();
        if !matches!(
            tag,
            "svg" | "metadata" | "defs" | "clipPath" | "path" | "g" | "image" | "text" | "rect"
        ) {
            return Err(invalid(format!(
                "Generated SVG contains an unsupported element: {tag}"
            )));
        }
        for attr in node.attributes() {
            if attr.namespace().is_some() {
                return Err(invalid("Generated SVG contains a namespaced attribute"));
            }
            svg_attribute(tag, attr.name(), attr.value())?;
        }
        let mut content = String::new();
        let mut tail = false;
        for child in node.children() {
            if child.is_element() {
                tail = true;
            }
            if child.is_text() {
                let t = child.text().unwrap_or("");
                if tail && !t.trim().is_empty() {
                    return Err(invalid("Generated SVG contains unexpected tail text"));
                }
                if !tail {
                    content.push_str(t);
                }
            }
        }
        if tag == "metadata" {
            if node.attribute("id") != Some("metafile-render-raster-fallback")
                || node.attribute("data-mime") != Some("image/png")
                || fallback.is_some()
            {
                return Err(invalid(
                    "Generated SVG fallback metadata is invalid or duplicated",
                ));
            }
            fallback = Some(png_source(&format!(
                "data:image/png;base64,{}",
                content.trim()
            ))?);
        } else if tag != "text" && !content.trim().is_empty() {
            return Err(invalid(format!(
                "Generated SVG element must not contain text: {tag}"
            )));
        }
    }
    let bytes = fallback.ok_or_else(|| invalid("Generated SVG does not contain a PNG fallback"))?;
    Ok((bytes, width as u32, height as u32))
}
