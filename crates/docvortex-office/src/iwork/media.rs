//! iWork 媒体只接受 Data 目录中的直接引用。位图按原始编码复用，PDF 仅渲染第一页。
use super::*;
use crate::images::{serialize_office_image, uri};
use docvortex_common::image_encoding;
use docvortex_pdfium::{PdfDocument, clamp_render_scale_to_max_edge};
use image::{ImageFormat, ImageReader};
use std::io::Cursor;

/// 按固定版的二倍缩放和 2048 长边上限取图，所有 PDFium 句柄在函数返回前关闭。
fn pdf_image(data: &[u8]) -> Option<String> {
    let doc = PdfDocument::open(data).ok()?;
    let page = doc.page(0).ok()?;
    let scale =
        clamp_render_scale_to_max_edge(2., page.geometry.width.max(page.geometry.height), 2048);
    let image = page.render(scale).ok()?;
    let bytes = image_encoding::png(&image.data, image.width, image.height, false)?;
    Some(uri(&bytes, "image/png"))
}
/// 校验图片头与尺寸后保留 PNG、JPEG、WebP 原始字节。其它受支持格式复用公共图片序列化。
fn media_uri(data: &[u8], name: &str) -> Result<Option<String>> {
    if data.starts_with(b"%PDF") {
        return Ok(pdf_image(data));
    }
    let Ok(format) = image::guess_format(data) else {
        return Ok(None);
    };
    let Ok((w, h)) = ImageReader::with_format(Cursor::new(data), format).into_dimensions() else {
        return Ok(None);
    };
    if u64::from(w) * u64::from(h) > 64_000_000 {
        return Err(limit("iWork image exceeds pixel limit"));
    }
    Ok(match format {
        ImageFormat::Png => {
            let Ok(mut reader) = png::Decoder::new(Cursor::new(data)).read_info() else {
                return Ok(None);
            };
            reader.finish().ok().map(|_| uri(data, "image/png"))
        }
        ImageFormat::Jpeg => Some(uri(data, "image/jpeg")),
        ImageFormat::WebP => Some(uri(data, "image/webp")),
        ImageFormat::Tiff | ImageFormat::Bmp | ImageFormat::Gif => {
            serialize_office_image(data, name, "", None, false)
        }
        _ => None,
    })
}
impl Canvas<'_, '_> {
    /// 物理媒体按路径计费一次；重复引用使用缓存，同时累加实际编码后在模型中的大小。
    pub(super) fn image(&mut self, item: &Value) -> Result<Blocks> {
        let fields: &[&str] = if item["kind"] == "movie" {
            &["poster"]
        } else {
            &["data", "poster"]
        };
        for field in fields {
            let Some(id) = item[*field].as_u64() else {
                continue;
            };
            let path = string(&self.index["media"][id.to_string()]);
            if !path.starts_with("Data/") || path.split('/').any(|p| p == "..") {
                continue;
            }
            if !self.images.contains_key(path) {
                // 早期包名含 UTF-8 字节但未标记语言位，ZIP 读取器会按 CP437 解读。
                let alt;
                let actual = if self.pkg.contains(path) || path.is_ascii() {
                    path
                } else {
                    alt = crate::rtf::codec::decode(path.as_bytes(), 437);
                    alt.as_ref()
                };
                let Some(part) = self.pkg.entries.get(actual).filter(|p| p.supported()) else {
                    continue;
                };
                self.remaining = self
                    .remaining
                    .checked_sub(part.size)
                    .ok_or_else(|| limit("iWork media exceeds document budget"))?;
                let data = match self.pkg.read(actual, part.size) {
                    Ok(b) => media_uri(&b, path)?,
                    Err(e) if e.code == "resource_limit" => {
                        return Err(limit("iWork member exceeds the declared size"));
                    }
                    Err(_) => None,
                };
                self.images.insert(path.into(), data);
            }
            if let Some(uri) = self.images.get(path).and_then(Option::as_ref) {
                self.encoded += uri.len();
                if self.encoded > MAX_ASSETS as usize * 4 / 3 {
                    return Err(limit("iWork image references exceed document budget"));
                }
                return Ok(vec![json!({"type":"image","image_base64":uri})]);
            }
        }
        report(
            &mut self.diagnostics,
            "iwork_missing_image",
            "Cannot read the referenced image or poster",
        );
        Ok(vec![])
    }
}
