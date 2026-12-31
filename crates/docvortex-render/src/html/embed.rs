//! 将显式登记的素材内嵌到已渲染 HTML，不解析系统路径，不访问网络。
use base64::{Engine, engine::general_purpose::STANDARD};
use docvortex_common::{
    assets::{AssetStore, parse_image_data_uri_strict},
    markup::{Markup, ROOT},
};
use docvortex_schema::{Result, invalid, validate_image_sidecar_path};
use percent_encoding::percent_decode_str;
use regex::Regex;
use std::sync::LazyLock;

/// 取媒体类型并将路径转换成完整 data URI。已内嵌数据验证后原样保留。
fn inline(source: &str, assets: &AssetStore) -> Result<Option<String>> {
    static SCHEME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z][A-Za-z0-9+.-]*:").unwrap());
    if source.starts_with("data:") {
        parse_image_data_uri_strict(source)?;
        return Ok(None);
    }
    if source.starts_with("//") || SCHEME.is_match(source.trim_start()) {
        return Err(invalid(format!("Image is not materialized: {source}")));
    }
    let path = validate_image_sidecar_path(&percent_decode_str(source).decode_utf8_lossy())?;
    let data = assets
        .get(&path)?
        .ok_or_else(|| invalid(format!("Missing materialized HTML image: {path}")))?;
    let mime = mime_guess::from_path(&path)
        .first_raw()
        .filter(|v| v.starts_with("image/"))
        .ok_or_else(|| invalid(format!("Unsupported image type: {path}")))?;
    let mut out = format!("data:{mime};base64,");
    STANDARD.encode_string(data, &mut out);
    Ok(Some(out))
}
/// 内嵌正文、表格、SVG 和 picture 资源，移除会重新引入外部图片的 srcset。
pub fn embed_html_images(html: &str, assets: &AssetStore) -> Result<String> {
    let mut doc = Markup::parse_explicit(html);
    let images = doc
        .descendants(ROOT)
        .filter(|&id| match doc[id].name.as_str() {
            "img" | "image" => true,
            "source" => doc.ancestors(id).any(|p| doc[p].name == "picture"),
            _ => false,
        })
        .collect::<Vec<_>>();
    for id in images {
        let node = &mut doc[id];
        let attr = match node.name.as_str() {
            "image" if node.attr("href").is_none_or(str::is_empty) => "xlink:href",
            "image" => "href",
            _ => "src",
        };
        let Some(src) = node.attr(attr).filter(|s| !s.is_empty()) else {
            if node.attr("srcset").is_some_and(|s| !s.is_empty()) {
                return Err(invalid("Image srcset has no materialized src"));
            }
            continue;
        };
        if let Some(uri) = inline(src, assets)? {
            node.attrs.insert(attr.into(), uri);
        }
        node.attrs.remove("srcset");
    }
    Ok(doc.html(ROOT))
}
#[cfg(test)]
mod tests {
    use super::*;
    /// 文件路径和普通文字分离，SVG 两种属性和 picture 分支遵守同一资源边界。
    #[test]
    fn elements() {
        let bytes=STANDARD.decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jRZkAAAAASUVORK5CYII=").unwrap();
        let assets = AssetStore::from_files([("images/a b.png", bytes.clone())]).unwrap();
        let html = r#"<!doctype html><p>images/a b.png</p><img src="images/a%20b.png" srcset="bad 2x"><table><tr><td><img src="images/a b.png"></td></tr></table><svg><image href="images/a%20b.png"/><image xlink:href="images/a b.png"/></svg><picture><source src="images/a b.png"></picture><audio><source src="audio.mp3"></audio>"#;
        let actual = embed_html_images(html, &assets).unwrap();
        assert!(actual.starts_with("<!DOCTYPE html>\n<p>images/a b.png</p>"));
        assert!(!actual.contains("srcset"));
        assert!(!actual.contains("</image>"));
        assert!(actual.contains(r#""/></svg>"#));
        assert_eq!(
            actual
                .matches(&format!(
                    "data:image/png;base64,{}",
                    STANDARD.encode(&bytes)
                ))
                .count(),
            5
        );
        assert_eq!(assets.require("images/a b.png").unwrap(), bytes);
        assert_eq!(
            embed_html_images(&actual, &assets)
                .unwrap()
                .matches("data:image/png;")
                .count(),
            5
        )
    }
    /// 不使用系统 MIME 数据库，拒绝越界、外部、缺失和没有主地址的候选图片。
    #[test]
    fn policy() {
        let assets = AssetStore::from_files([
            ("one.webp", b"RIFF0000WEBP".to_vec()),
            ("file.txt", vec![1]),
        ])
        .unwrap();
        let actual = embed_html_images("<img src='one.webp'>", &assets).unwrap();
        assert!(actual.contains("data:image/webp;base64,"));
        for path in [
            "images/missing.png",
            "../outside.png",
            "/outside.png",
            "%2e%2e/outside.png",
            "https://host/image.png",
            "//host/image.png",
            "data:text/html;base64,SGk=",
            "file.txt",
        ] {
            assert!(
                embed_html_images(&format!("<img src='{path}'>"), &assets).is_err(),
                "{path}"
            );
        }
        assert!(embed_html_images("<img srcset='bad'>", &assets).is_err())
    }
}
