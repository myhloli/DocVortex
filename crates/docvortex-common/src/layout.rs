//! PDF 页面几何扩展的校验、页码重映射与分批合并。
use docvortex_schema::{BlockType, Extensions, MiddleJson, RawBlock, Result, invalid};
pub use docvortex_schema::{LAYOUT_EXTENSION, normalize_layout_dimensions, round_layout_dimension};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashSet};

/// 模型中可以持有视觉裁图的四类顶层块。
pub const MODEL_JSON_VISUAL_BLOCK_TYPES: &[BlockType] = &[
    BlockType::Chart,
    BlockType::Equation,
    BlockType::Image,
    BlockType::Table,
];

/// 将一份扩展独立规范化，复用模型入库的半点进位和退化尺寸过滤规则。
fn normalized(layout: Value) -> Value {
    let mut extensions = Map::from_iter([(LAYOUT_EXTENSION.to_owned(), layout)]);
    normalize_layout_dimensions(&mut extensions);
    extensions.remove(LAYOUT_EXTENSION).unwrap()
}

/// 从版面记录提取非负页号，非法值保留在诊断上下文中。
fn page_index(page: &Value) -> Result<usize> {
    let idx = &page["page_idx"];
    idx.as_u64().map(|i| i as usize).ok_or_else(|| {
        let label = match idx {
            Value::Null => "None".into(),
            Value::Bool(true) => "True".into(),
            Value::Bool(false) => "False".into(),
            Value::String(v) => v.to_owned(),
            n => n.to_string(),
        };
        invalid(format!("Invalid or duplicate layout page_idx={label}"))
    })
}

/// 将分批解析的局部页号投影回源文档页号，不改变传入扩展。
pub fn remap_layout_geometry(extension: &Value, page_indices: Option<&[usize]>) -> Result<Value> {
    let mut out = extension.clone();
    if let Some(indices) = page_indices.filter(|i| !i.is_empty()) {
        for page in out
            .get_mut("pages")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| invalid("Missing layout pages"))?
        {
            let i = page_index(page)?;
            page["page_idx"] = (*indices.get(i).ok_or_else(|| {
                invalid(format!("Layout page_idx={i} is outside page_index_map"))
            })?)
            .into();
        }
    }
    Ok(normalized(out))
}

/// 当前批次整页覆盖旧记录，缺页显式清除。其余扩展必须保持一致。
pub fn merge_layout_extensions(
    previous: &Extensions,
    current: &Extensions,
    current_page_indices: Option<&[usize]>,
) -> Result<Extensions> {
    let (mut left, mut right) = (previous.clone(), current.clone());
    let first = left.remove(LAYOUT_EXTENSION).filter(|v| !v.is_null());
    let second = right.remove(LAYOUT_EXTENSION).filter(|v| !v.is_null());
    if left != right {
        return Err(invalid("Incompatible document extensions"));
    }
    if first.is_some() || second.is_some() {
        let selected = current_page_indices.map(|ids| ids.iter().copied().collect::<HashSet<_>>());
        let mut by_page = BTreeMap::new();
        for (batch, layout) in [first, second].into_iter().enumerate() {
            if let Some(layout) = layout {
                if layout["version"].as_u64() != Some(1) {
                    return Err(invalid("Unsupported layout extension in batch"));
                }
                for page in layout["pages"]
                    .as_array()
                    .ok_or_else(|| invalid("Missing layout pages"))?
                {
                    let idx = page_index(page)?;
                    if selected
                        .as_ref()
                        .is_none_or(|set| set.contains(&idx) == (batch == 1))
                    {
                        by_page.insert(idx, page.clone());
                    }
                }
            }
        }
        left.insert(
            LAYOUT_EXTENSION.into(),
            json!({"version":1,"pages":by_page.into_values().collect::<Vec<_>>() }),
        );
        normalize_layout_dimensions(&mut left);
    }
    Ok(left)
}

/// 校验原版排版要求的页尺寸、旋转及每个顶层块的几何位置。
pub fn read_layout_geometry(middle: &MiddleJson) -> Result<BTreeMap<usize, [u64; 2]>> {
    let ext = middle
        .extensions
        .get(LAYOUT_EXTENSION)
        .and_then(Value::as_object)
        .ok_or_else(|| {
            invalid(format!(
                "Missing extensions.{LAYOUT_EXTENSION}; reparse the source PDF"
            ))
        })?;
    if ext.get("version").and_then(Value::as_u64) != Some(1) {
        return Err(invalid(format!("Unsupported {LAYOUT_EXTENSION} version")));
    }
    let pages = ext
        .get("pages")
        .and_then(Value::as_array)
        .ok_or_else(|| invalid(format!("{LAYOUT_EXTENSION}.pages must be a list")))?;
    let mut sizes = BTreeMap::new();
    for page in pages {
        if !page.is_object() {
            return Err(invalid("Layout page geometry must be an object"));
        }
        let i = page_index(page)?;
        if sizes.contains_key(&i) {
            return Err(invalid(format!("Invalid or duplicate layout page_idx={i}")));
        }
        let dims =
            ["width_pt", "height_pt"].map(|key| round_layout_dimension(&page[key]).unwrap_or(0));
        if dims.contains(&0) {
            return Err(invalid(format!(
                "Invalid layout page dimensions: page_idx={i}"
            )));
        }
        sizes.insert(i, dims);
        if let Some(value) = page.get("image_rotations")
            && !value.as_object().is_some_and(|rot| {
                rot.iter().all(|(k, v)| {
                    !k.is_empty()
                        && k.bytes().all(|b| b.is_ascii_digit())
                        && matches!(v.as_u64(), Some(0 | 90 | 180 | 270))
                })
            })
        {
            return Err(invalid(format!("Invalid image rotations: page_idx={i}")));
        }
    }
    for page in &middle.pages {
        let i = page.page_idx;
        if !sizes.contains_key(&i) {
            return Err(invalid(format!(
                "Missing layout page dimensions: page_idx={i}"
            )));
        }
        if let Some(block) = page.blocks.iter().find(|b| b.bbox.is_none()) {
            return Err(invalid(format!(
                "Missing layout bbox: page_idx={i}, block_index={}",
                block
                    .index
                    .map_or_else(|| "None".to_string(), |j| j.to_string())
            )));
        }
    }
    Ok(sizes)
}

/// 仅记录有实际图像数据的视觉块，索引取模型原始顺序。
pub fn attach_layout_image_rotations(
    extension: &mut Value,
    model_pages: &[Vec<RawBlock>],
    page_indices: Option<&[usize]>,
) -> Result<()> {
    let pages = extension
        .get_mut("pages")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| invalid("Missing layout pages"))?;
    let map = pages
        .iter()
        .enumerate()
        .map(|(j, v)| Ok((page_index(v)?, j)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    if let Some(indices) = page_indices
        && indices.len() != model_pages.len()
    {
        return Err(invalid(if indices.len() > model_pages.len() {
            "zip() argument 2 is shorter than argument 1"
        } else {
            "zip() argument 2 is longer than argument 1"
        }));
    }
    for (local, blocks) in model_pages.iter().enumerate() {
        let i = page_indices.map_or(local, |ids| ids[local]);
        let Some(&j) = map.get(&i) else { continue };
        let rotations = blocks
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                b.get("type").and_then(Value::as_str).is_some_and(|s| {
                    MODEL_JSON_VISUAL_BLOCK_TYPES
                        .iter()
                        .any(|kind| kind.as_str() == s)
                }) && b
                    .get("image_base64")
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.is_empty())
                    && matches!(b.get("angle").and_then(Value::as_u64), Some(90 | 180 | 270))
            })
            .map(|(k, b)| (k.to_string(), b["angle"].clone()))
            .collect::<Map<_, _>>();
        if !rotations.is_empty() {
            pages[j]["image_rotations"] = rotations.into()
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 验证选页乱序、尺寸取整、图像旋转以及跨批次缺页删除。
    #[test]
    fn layout_batches() {
        let raw = json!({"version":1,"pages":[{"page_idx":0,"width_pt":1.49,"height_pt":1.5},{"page_idx":1,"width_pt":9,"height_pt":12}]});
        assert!(remap_layout_geometry(&raw, Some(&[4])).is_err());
        let mut mapped = remap_layout_geometry(&raw, Some(&[4, 2])).unwrap();
        let blocks=serde_json::from_value::<Vec<Vec<RawBlock>>>(json!([[{"type":"chart","angle":90},{"type":"image","image_base64":"x","angle":270}],[]])).unwrap();
        attach_layout_image_rotations(&mut mapped, &blocks, Some(&[4, 2])).unwrap();
        let left = Map::from_iter([(LAYOUT_EXTENSION.to_owned(), mapped)]);
        let ext = merge_layout_extensions(&left, &Extensions::new(), Some(&[2])).unwrap();
        assert_eq!(
            ext[LAYOUT_EXTENSION]["pages"],
            json!([{"page_idx":4,"width_pt":1,"height_pt":2,"image_rotations":{"1":270}}])
        );
        assert_eq!(raw["pages"][0]["page_idx"], 0);
    }
}
