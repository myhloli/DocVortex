//! TeX 仅引用受支持的相对文件，WebP 按实际引用顺序去重转码。
use docvortex_common::{
    assets::{
        AssetStore, add_image, folded_path, rewrite_markup_sources, validate_decoded_raster_size,
        validate_image_payload,
    },
    unicode::is_space,
};
use docvortex_schema::{
    BlockContent, BlockType, MiddleJson, Result, invalid, validate_image_sidecar_path,
};
use image::{ImageFormat, ImageReader};
use percent_encoding::percent_decode_str;
use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
    path::Path,
};

/// 允许宿主指定资源根路径，保留 POSIX 根和盘符根末尾的分隔符。
pub(super) fn base_path(base: &str) -> Result<String> {
    if base.contains(['\0', '\r', '\n']) {
        return Err(invalid(
            "asset_base_path must not contain control characters",
        ));
    }
    let s = base.replace('\\', "/");
    Ok(if s == "/" || s.chars().count() == 3 && s.ends_with(":/") {
        s
    } else {
        s.trim_end_matches('/').into()
    })
}
/// 仅允许可直接由 XeLaTeX 读取的安全文件，避免破坏 detokenize 参数边界。
pub(super) fn image_path(path: &str, base: &str) -> Option<String> {
    let path = validate_image_sidecar_path(path).ok()?;
    let extension = Path::new(&path).extension()?.to_str()?.to_ascii_lowercase();
    if !matches!(extension.as_str(), "jpeg" | "jpg" | "pdf" | "png") {
        return None;
    }
    let sep = if base.is_empty() || base.ends_with('/') {
        ""
    } else {
        "/"
    };
    let path = format!("{base}{sep}{path}");
    (!path.contains(['%', '{', '}']) && !path.bytes().any(|c| c.is_ascii_control())).then_some(path)
}
/// 排除绝对 URI 和页面片段，表格内无法解析的图片由上层显示替代文本。
pub(super) fn html_path(source: &str, base: &str) -> Option<String> {
    let path = source.trim_matches(is_space);
    (!path.starts_with('#'))
        .then(|| image_path(path, base))
        .flatten()
}
/// 转码前复核旁文件声明和像素预算，与打包格式复用相同的编码策略。
fn convert(data: &[u8], cache: Option<&crate::WebpCache>) -> Result<crate::raster::Prepared> {
    validate_image_payload(data, "webp")?;
    let reader = || ImageReader::with_format(Cursor::new(data), ImageFormat::WebP);
    let (w, h) = reader()
        .into_dimensions()
        .map_err(|e| invalid(e.to_string()))?;
    validate_decoded_raster_size(w, h)?;
    crate::raster::webp(data, cache).map_err(invalid)
}
/// 在导出副本内重写块载荷和 HTML 引用，既不访问文件系统也不回写调用方素材。
pub fn prepare_images(doc: &mut MiddleJson, assets: AssetStore) -> Result<AssetStore> {
    prepare_images_with_cache(doc, assets, None, &[])
}
/// 与同一快照中的打包格式复用图片，TeX 旁文件仍独立分配安全名称。
pub fn prepare_images_with_cache(
    doc: &mut MiddleJson,
    assets: AssetStore,
    images: Option<&crate::WebpCache>,
    reserved_names: &[String],
) -> Result<AssetStore> {
    let webp = assets
        .paths()
        .filter(|p| p.to_ascii_lowercase().ends_with(".webp"))
        .collect::<HashSet<_>>();
    if webp.is_empty() {
        return Ok(assets);
    }
    let mut out = assets.select(|path| !webp.contains(path));
    let mut occupied = out
        .paths()
        .chain(reserved_names.iter().map(String::as_str))
        .map(folded_path)
        .collect();
    let mut cache = HashMap::<String, String>::new();
    let mut resolve = |path: &str| -> Result<String> {
        if let Some(value) = cache.get(path) {
            return Ok(value.clone());
        }
        let image = convert(assets.require(path)?, images)?;
        let output = add_image(
            &mut out,
            &path[..path.len() - 5],
            image.ext,
            image.data,
            Some(&mut occupied),
        )?;
        cache.insert(path.into(), output.clone());
        Ok(output)
    };
    for page in &mut doc.pages {
        let mut pending = page.blocks.iter_mut().rev().collect::<Vec<_>>();
        while let Some(image) = pending.pop() {
            if image.kind.has_payload() {
                if let Some(path) = image.image_path.as_mut()
                    && webp.contains(path.as_str())
                {
                    *path = resolve(path)?;
                }
                if image.kind != BlockType::Equation
                    && let BlockContent::Text(text) = &mut image.content
                {
                    *text = rewrite_markup_sources(text, |source, _| {
                        if source.to_ascii_lowercase().ends_with(".webp")
                            && let Ok(path) = validate_image_sidecar_path(
                                &percent_decode_str(source).decode_utf8_lossy(),
                            )
                            && webp.contains(path.as_str())
                        {
                            return resolve(&path).map(Some);
                        }
                        Ok(None)
                    })?;
                }
            } else {
                pending.extend(image.children_mut().iter_mut().rev());
            }
        }
    }
    Ok(out)
}
