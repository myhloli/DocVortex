//! 旁文件仅取自正文图片引用。模型引用、代码示例和未使用的素材不参与导出。
use super::*;
use crate::schema::{BlockContent, BlockType, validate_image_sidecar_path};
use aho_corasick::AhoCorasick;
use percent_encoding::percent_decode_str;
use std::collections::{HashMap, HashSet};

/// 按内容和扩展名合并实际引用，优先保留文档中首次出现的名字，不向调用方原件回写。
pub(super) fn compact(middle: &mut MiddleJson, assets: &AssetStore) -> Result<AssetStore> {
    if assets.is_empty() {
        return Ok(assets.clone());
    }
    let mut names = HashMap::new();
    let mut resolve = |source: &str, original: &str| -> Result<Option<String>> {
        let Ok(path) = validate_image_sidecar_path(source) else {
            return Ok(None);
        };
        let Some(digest) = assets.digest(&path)? else {
            return Ok(None);
        };
        let ext = Path::new(&path).extension().map(|s| s.to_ascii_lowercase());
        let first = names.entry((digest, ext)).or_insert(path);
        Ok((first != original).then(|| first.clone()))
    };
    for page in &mut middle.pages {
        let mut pending = page.blocks.iter_mut().rev().collect::<Vec<_>>();
        while let Some(block) = pending.pop() {
            if !block.kind.has_payload() {
                pending.extend(block.children_mut().iter_mut().rev());
                continue;
            }
            if let Some(path) = &mut block.image_path
                && let Some(first) = resolve(path, path)?
            {
                *path = first;
            }
            if block.kind != BlockType::Equation
                && let BlockContent::Text(text) = &mut block.content
                && text.contains('<')
            {
                *text = assets::rewrite_markup_sources(text, |source, _| {
                    let decoded = percent_decode_str(source).decode_utf8_lossy();
                    let path = if decoded != source && assets.get(source).ok().flatten().is_none() {
                        &*decoded
                    } else {
                        source
                    };
                    resolve(path, source)
                })?;
            }
        }
    }
    let referenced = names.into_values().collect::<HashSet<_>>();
    Ok(assets.select(|name| referenced.contains(name)))
}

/// 一批格式共享一个路径检索器，所有者用序号关联，避免持有指向同一结构体的引用。
pub(super) struct References {
    scanner: AhoCorasick,
    owners: Vec<usize>,
}

impl References {
    /// 收集路径在不同渲染器中的 URL、HTML 属性和 JSON 字符串写法。
    pub(super) fn new(assets: &AssetStore) -> Result<Self> {
        let mut patterns = Vec::new();
        let mut owners = Vec::new();
        for (index, path) in assets.paths().enumerate() {
            let encoded = render::fragments::normalize_image_source(path);
            let escaped = assets::escape_html(&encoded, true);
            let raw_html = assets::escape_html(path, true);
            let quoted = serde_json::to_string(path)?;
            let variants = [
                path,
                &encoded,
                &escaped,
                &raw_html,
                &quoted[1..quoted.len() - 1],
            ];
            for (i, variant) in variants.iter().enumerate() {
                if !variants[..i].contains(variant) {
                    patterns.push(variant.to_string());
                    owners.push(index);
                }
            }
        }
        let scanner =
            AhoCorasick::new(&patterns).map_err(|e| crate::schema::invalid(e.to_string()))?;
        Ok(Self { scanner, owners })
    }

    /// 只保留目标正文仍引用的图片，跳过渲染器省略的公式和预览图。
    pub(super) fn select(&self, assets: &AssetStore, content: &[u8]) -> AssetStore {
        let mut used = vec![false; assets.len()];
        for hit in self.scanner.find_overlapping_iter(content) {
            used[self.owners[hit.pattern().as_usize()]] = true;
        }
        let mut flags = used.into_iter();
        assets.select(|_| flags.next().unwrap())
    }
}
