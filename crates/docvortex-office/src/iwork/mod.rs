//! iWork IWA 索引投影。正文、图表和附件只沿源文档引用读取，标题及脚注按所在页收集。
use crate::{
    DocumentError, DocumentProperties, FileSuffix, Package, RawPages, Result, failed, raw_pages,
};
use docvortex_common::{
    assets::escape_html,
    content::{spans::text_spans, text::split_lines},
};
use docvortex_formats::iwa;
use docvortex_schema::Diagnostic;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
mod media;
mod pages;
mod tables;
mod text;

const MAX_PAGES: usize = 10_000;
const MAX_ASSETS: u64 = 128 * 1024 * 1024;
type Blocks = Vec<Value>;
type Pages = Vec<Blocks>;
/// 可选索引字段未出现时使用空序列。
fn values(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
/// 文本字段缺省时保持空白，不把 null 转为文字。
fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
/// 对象图的编号始终为无符号整数，缺失引用不参与列表。
fn ids(v: &Value) -> impl Iterator<Item = u64> + '_ {
    values(v).iter().filter_map(Value::as_u64)
}
/// 返回超出文档级资源上限的标准错误。
fn limit(message: &str) -> DocumentError {
    DocumentError::limit(message, None)
}
/// 诊断顺序与首次访问源对象的顺序一致。
fn report(diags: &mut Vec<Diagnostic>, code: &str, message: impl Into<String>) {
    diags.push(Diagnostic::new(code, message, None));
}
struct Canvas<'a, 'd> {
    pkg: &'a Package<'d>,
    index: &'a Value,
    diagnostics: Vec<Diagnostic>,
    emitted: HashSet<u64>,
    remaining: u64,
    encoded: usize,
    images: HashMap<String, Option<String>>,
    notes: HashSet<u64>,
    captions: HashSet<u64>,
    toc: HashSet<u64>,
    threaded: HashMap<u64, Option<u64>>,
}
impl<'a, 'd> Canvas<'a, 'd> {
    /// 一份文档的预算只在显示的对象间共享。新文档重新初始化所有去重集合。
    fn new(pkg: &'a Package<'d>, index: &'a Value) -> Self {
        Self {
            pkg,
            index,
            diagnostics: vec![],
            emitted: HashSet::new(),
            remaining: MAX_ASSETS,
            encoded: 0,
            images: HashMap::new(),
            notes: HashSet::new(),
            captions: HashSet::new(),
            toc: HashSet::new(),
            threaded: HashMap::new(),
        }
    }
    /// 读取 ID 对应的内容，引用的生命周期取自索引，递归时无需复制对象树。
    fn storage(&self, id: u64) -> Option<&'a Value> {
        self.index["text"]["storages"].get(id.to_string())
    }
    /// 缺失的坐标取零，几何相同时稳定保留输入顺序。
    fn ordered(&self, items: impl Iterator<Item = u64>) -> Vec<u64> {
        let mut items: Vec<_> = items
            .map(|id| {
                let el = &self.index["elements"][id.to_string()];
                (
                    id,
                    el["y"].as_f64().unwrap_or_default(),
                    el["x"].as_f64().unwrap_or_default(),
                )
            })
            .collect();
        items.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.total_cmp(&b.2)));
        items.into_iter().map(|a| a.0).collect()
    }
    /// 防止分组循环及同一图元重复展示，未实现的表格格式只允许在非工作簿内恢复。
    fn emit(&mut self, id: u64, depth: usize) -> Result<Blocks> {
        if self.emitted.contains(&id) {
            return Ok(vec![]);
        }
        if depth >= 64 {
            return Err(limit("iWork object nesting exceeds the depth limit"));
        }
        self.emitted.insert(id);
        let key = id.to_string();
        let idx = self.index;
        if let Some(t) = idx["tables"].get(&key) {
            return match tables::blocks(t, &mut self.diagnostics) {
                Err(e) if e.code == "file_type_unsupported" && idx["suffix"] != "numbers" => {
                    report(
                        &mut self.diagnostics,
                        "iwork_unsupported_table",
                        e.to_string(),
                    );
                    Ok(vec![])
                }
                v => v,
            };
        }
        let Some(item) = idx["elements"].get(&key) else {
            report(
                &mut self.diagnostics,
                "iwork_missing_object",
                format!("Missing drawable {id}"),
            );
            return Ok(vec![]);
        };
        let mut out = vec![];
        match string(&item["kind"]) {
            "comment" => (),
            "image" | "movie" => return self.image(item),
            "chart" => {
                if let Some(block) = tables::chart(&idx["charts"][&key]) {
                    out.push(block)
                } else {
                    report(
                        &mut self.diagnostics,
                        "iwork_missing_chart",
                        "Chart has no readable data grid",
                    )
                }
            }
            "group" => {
                for child in self.ordered(ids(&item["children"])) {
                    out.extend(self.emit(child, depth + 1)?)
                }
            }
            _ => {
                let text_id = self
                    .threaded
                    .get(&id)
                    .copied()
                    .unwrap_or_else(|| item["text"].as_u64());
                if let Some(storage) = text_id.and_then(|s| self.storage(s)) {
                    out = self
                        .story(storage, text::Story::Shape(depth + 1))?
                        .into_iter()
                        .flatten()
                        .collect();
                    if idx["suffix"] == "key" {
                        for b in &mut out {
                            if matches!(string(&b["type"]), "doc_title" | "paragraph_title") {
                                b["type"] = "text".into();
                                if let Some(map) = b.as_object_mut() {
                                    map.remove("level");
                                }
                            }
                        }
                    }
                }
            }
        }
        Ok(out)
    }
}
/// 解析只读索引并按源顺序输出页面、属性和非致命诊断。无可见内容保留一个逻辑页。
pub fn convert_iwork(
    data: &[u8],
    suffix: FileSuffix,
) -> Result<(RawPages, DocumentProperties, Vec<Diagnostic>)> {
    let (pkg, index) = iwa::open(data, suffix, false)?;
    let mut canvas = Canvas::new(&pkg, &index);
    let mut pages = match suffix {
        FileSuffix::Pages => canvas.pages_document()?,
        FileSuffix::Numbers => canvas.numbers_pages()?,
        _ => canvas.keynote_pages()?,
    };
    if pages.is_empty() {
        pages.push(vec![])
    }
    Ok((
        raw_pages(pages)?,
        iwa::properties(&index),
        canvas.diagnostics,
    ))
}

#[cfg(test)]
mod tests;
