//! EPUB 内嵌资源按实际归档字节去重，失败的来源同样缓存以免多次调用宿主。
use crate::{
    RenderFormat,
    raster::{self, Prepared},
};
use docvortex_common::{assets::MAX_IMAGE_DATA_URI_BYTES, unicode::is_space};
use docvortex_schema::{Block, validate_image_sidecar_path};
use percent_encoding::percent_decode_str;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};

pub(super) struct Registry<'a> {
    sources: raster::Sources<'a>,
    cache: HashMap<String, Option<String>>,
    pub items: BTreeMap<String, (&'static str, std::sync::Arc<[u8]>)>,
}
impl<'a> Registry<'a> {
    /// 单次输出独享缓存，跨文档不保留回调或图片数据。
    pub fn new(sources: raster::Sources<'a>) -> Self {
        Self {
            sources,
            cache: HashMap::new(),
            items: BTreeMap::new(),
        }
    }
    /// 按来源取图，按转换后的图片内容复用归档成员。
    fn load(&mut self, s: &str, uri: bool) -> Option<String> {
        if uri && s.len() > MAX_IMAGE_DATA_URI_BYTES {
            return None;
        }
        let key = if uri {
            format!("data:{}", hex::encode(Sha256::digest(s.as_bytes())))
        } else {
            format!("path:{s}")
        };
        if let Some(found) = self.cache.get(&key) {
            return found.clone();
        }
        let result = if uri {
            raster::data_uri(s, RenderFormat::Epub, self.sources.cache)
        } else {
            raster::relative(s, self.sources, RenderFormat::Epub)
        };
        let url = result.ok().and_then(|image| self.register(image));
        self.cache.insert(key, url.clone());
        url
    }
    /// 未在清单登记的格式不产生正文引用。
    fn register(&mut self, image: Prepared) -> Option<String> {
        let mime = match image.ext {
            "jpg" => "image/jpeg",
            "png" => "image/png",
            "gif" => "image/gif",
            _ => return None,
        };
        let name = format!("{}.{}", hex::encode(Sha256::digest(&image.data)), image.ext);
        let path = format!("../assets/{name}");
        self.items.entry(name).or_insert((mime, image.data));
        Some(path)
    }
    /// 块级图片优先旁文件，无法使用时尝试已有内嵌素材。
    pub fn block(&mut self, b: &Block) -> Option<String> {
        b.image_path
            .as_deref()
            .filter(|p| !p.is_empty())
            .and_then(|p| self.load(p, false))
            .or_else(|| b.image_base64.as_deref().and_then(|s| self.load(s, true)))
    }
    /// 内嵌标签可引用相对 URL，查询参数和片段均不能用于读取包内文件。
    pub fn embedded(&mut self, source: &str) -> Option<String> {
        let source = source.trim_matches(is_space);
        if source
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
        {
            return self.load(source, true);
        }
        if source.is_empty() || source.starts_with(['/', '\\']) || source.contains(['?', '#']) {
            return None;
        }
        let path =
            validate_image_sidecar_path(&percent_decode_str(source).decode_utf8_lossy()).ok()?;
        self.load(&path, false)
    }
}
