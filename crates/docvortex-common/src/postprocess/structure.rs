//! 已确认的 PDF 结构保留节点身份，普通块仍走同一页内归组过程。
use super::{process_page_blocks, raw::*};
use docvortex_schema::{Result, invalid};
use serde_json::{Map, Value, json};
use std::collections::HashMap;

const KEY: &str = "_pdf_structure";

/// 调整可信节点的层次和索引，不重新推断成员关系。
fn finalize(b: &mut Value, pos: usize) -> Result<()> {
    if !b.is_object() {
        return Err(invalid("Invalid structure block"));
    }
    b["index"] = pos.into();
    match kind(b) {
        "list" | "index" => {
            if kind(b) == "list" {
                b["sub_type"] = "text".into()
            }
            let items = b
                .get_mut("content")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| invalid("Invalid list content"))?;
            for (i, child) in items.iter_mut().enumerate() {
                finalize(child, i)?
            }
        }
        "image" | "table" | "code" => {
            let mut body = json!({"type":format!("{}_body",kind(b)),"index":pos});
            if let Some(v) = b.get("bbox") {
                body["bbox"] = v.clone()
            }
            for k in ["content", "image_base64", "image_path", "image_url"] {
                if let Some(v) = remove(b, k) {
                    body[k] = v
                }
            }
            b["content"] = Value::Array(vec![body]);
            if kind(b) == "code" {
                b["sub_type"] = "code".into();
                if b.get("guess_lang").is_none() {
                    b["guess_lang"] = "txt".into()
                }
            }
        }
        _ => {}
    }
    Ok(())
}
/// 规则分支的局部索引映回原始页面，跳过行内节点。
fn remap(b: &mut Value, positions: &[usize]) {
    if let Some(j) = b["index"].as_u64().and_then(|i| positions.get(i as usize)) {
        b["index"] = (*j).into()
    }
    if let Some(items) = b.get_mut("content").and_then(Value::as_array_mut) {
        for child in items.iter_mut().filter(|c| {
            c.is_object()
                && !matches!(
                    kind(c),
                    "text" | "equation_inline" | "code_inline" | "hyperlink"
                )
        }) {
            remap(child, positions)
        }
    }
}
/// 按视觉父节点 ID 附着题注和脚注，找不到父节点时仍保留可读正文。
pub(super) fn process(blocks: Vec<Value>, positioned: bool) -> Result<Vec<Value>> {
    let (mut positions, mut ordinary, mut trusted) = (vec![], vec![], vec![]);
    for (i, mut block) in blocks.into_iter().enumerate() {
        if block.get(KEY).is_some() {
            finalize(&mut block, i)?;
            trusted.push(block)
        } else {
            positions.push(i);
            ordinary.push(block)
        }
    }
    let mut out = process_page_blocks(ordinary, Some(positioned))?;
    for b in &mut out {
        remap(b, &positions)
    }
    let mut parents = HashMap::new();
    for (i, b) in trusted.iter().enumerate() {
        if matches!(kind(b), "image" | "table" | "code") {
            let id = b[KEY]["node_id"]
                .as_str()
                .ok_or_else(|| invalid("Missing structure node_id"))?;
            parents.insert(id.to_owned(), i);
        }
    }
    for i in 0..trusted.len() {
        let marker = &trusted[i][KEY];
        let id = marker["visual_parent"]
            .as_str()
            .filter(|id| !id.is_empty())
            .or_else(|| marker["inferred_visual_parent"].as_str())
            .filter(|s| !s.is_empty());
        if let Some(id) = id {
            if let Some(&target) = parents.get(id) {
                let b = trusted[i].take();
                trusted[target]
                    .get_mut("content")
                    .and_then(Value::as_array_mut)
                    .ok_or_else(|| invalid("Invalid visual parent"))?
                    .push(b)
            } else {
                trusted[i]["type"] = "text".into()
            }
        }
    }
    out.extend(trusted.into_iter().filter(Value::is_object));
    Ok(out)
}
#[derive(Default)]
struct StructureLinks {
    previous: HashMap<(String, String), (usize, usize)>,
    previous_table: Option<(usize, usize)>,
    links: Map<String, Value>,
}
impl StructureLinks {
    /// 记录页码和嵌套路径，仅同一逻辑节点且严格连续的顶层块允许续接。
    fn visit(&mut self, b: &mut Value, page: usize, path: &mut Vec<usize>) -> Result<()> {
        if let Some(marker) = b.get(KEY).filter(|v| !v.is_null()) {
            let identity = marker["node_id"]
                .as_str()
                .ok_or_else(|| invalid("Invalid structure node_id"))?;
            for id in std::iter::once(identity)
                .chain(
                    arr(&marker["component_node_ids"])
                        .iter()
                        .filter_map(Value::as_str),
                )
                .chain(
                    marker["component_node_id"]
                        .as_str()
                        .filter(|s| !s.is_empty()),
                )
            {
                self.links
                    .entry(id)
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"page_idx":page,"block_path":path}))
            }
            if matches!(kind(b), "text" | "ref_text" | "list" | "table") {
                let key = (
                    marker["logical_id"].as_str().unwrap_or(identity).to_owned(),
                    kind(b).to_owned(),
                );
                remove(b, "continues_prev");
                if path.len() == 1
                    && let Some(prior) = self.previous.insert(key, (page, path[0]))
                    && prior.0.checked_add(1) == Some(page)
                    && (kind(b) != "table" || self.previous_table == Some(prior))
                {
                    b["continues_prev"] = true.into()
                }
            }
        }
        if let Some(children) = b.get_mut("content").and_then(Value::as_array_mut) {
            for (i, c) in children.iter_mut().enumerate() {
                if c["content"].is_string() || c["content"].is_array() {
                    path.push(i);
                    self.visit(c, page, path)?;
                    path.pop();
                }
            }
        }
        Ok(())
    }
}
/// 在跨页归并之后重新绑定最终路径，嵌套表不占用顶层前驱位置。
pub(super) fn finish(pages: &mut [Value], extension: Option<&mut Value>) -> Result<()> {
    let mut state = StructureLinks::default();
    for page in pages {
        let p = page["page_idx"]
            .as_u64()
            .ok_or_else(|| invalid("Missing page_idx"))? as usize;
        let blocks = page
            .get_mut("blocks")
            .and_then(Value::as_array_mut)
            .ok_or_else(|| invalid("Missing page blocks"))?;
        for (i, b) in blocks.iter_mut().enumerate() {
            state.visit(b, p, &mut vec![i])?;
            if kind(b) == "table" {
                state.previous_table = Some((p, i))
            }
        }
    }
    if let Some(ext) = extension.filter(|v| v.is_object()) {
        ext["blocks"] = Value::Object(state.links)
    }
    Ok(())
}
