//! 按文档根对象校验 iWork 类型，批量读取正文索引。图片由 Python 按引用读取。

use ::iwork::{
    chart::GridValue,
    drawable::Placement,
    keynote, metadata, pages,
    pb::{decode_nested, Message, Value as Field},
    style, table, Document, Kind, Package,
};
use pyo3::{exceptions::PyValueError, prelude::*};
use serde_json::{json, Value};
use std::collections::HashMap;

mod tables;
mod text;

const ROOT: &str = "Index/Document.iwa";
const MAX_IWA_BYTES: usize = 64 * 1024 * 1024;

// ZIP 中的 IWA 成员仍有一层 Snappy 压缩，在库分配解压空间前合计各块的实际输出长度。
fn check_streams(entries: &[(String, Vec<u8>)]) -> Result<(), String> {
    let mut total = 0;
    for (_, bytes) in entries {
        let mut stream = &bytes[..];
        while let [0, a, b, c, rest @ ..] = stream {
            let size = u32::from_le_bytes([*a, *b, *c, 0]) as usize;
            let (block, tail) = rest.split_at_checked(size).ok_or("Truncated IWA block")?;
            let length = snap::raw::decompress_len(block).map_err(|e| e.to_string())?;
            if length > ::iwork::iwa::BLOCK_SIZE || length > MAX_IWA_BYTES - total {
                return Err("resource_limit: IWA expansion limit exceeded".into());
            }
            total += length;
            stream = tail;
        }
        if !stream.is_empty() {
            return Err("Malformed IWA block".into());
        }
    }
    Ok(())
}

// 取按源顺序保存的对象引用，避免使用流名、ID 排序或样式表推断页序。
fn references(message: &Message, field: u32) -> impl Iterator<Item = u64> + '_ {
    message.all(field).filter_map(|v| match v {
        Field::Bytes(b) => decode_nested(b)?.varint(1),
        _ => None,
    })
}

// 只依赖主流即可检测类型和统计可见页，不要求展开母版、表格或图片。
fn directory(doc: &Document) -> Result<(Kind, Value), String> {
    let objects: HashMap<_, _> = doc
        .objects()
        .filter(|(path, _)| *path == ROOT)
        .map(|(_, o)| (o.identifier, o))
        .collect();
    let root = objects.get(&1).ok_or("Missing iWork document root")?;
    let message = Message::decode(root.payload())?;
    let mut count = None;
    let mut hidden = Vec::new();
    let kind = match root.message_type() {
        pages::TYPE_DOCUMENT
            if message.bytes(pages::document_field::SECTION).is_some()
                || message.bytes(pages::document_field::BODY_STORAGE).is_some() =>
        {
            Kind::Pages
        }
        1 => {
            // TN.Document 与 KN.Document 的类型号均为 1，指向表页或放映对象的字段不同。
            let target = |field| {
                references(&message, field)
                    .filter_map(|id| objects.get(&id))
                    .find(|o| o.message_type() == 2)
            };
            match (target(1), target(keynote::document_field::SHOW)) {
                (Some(_), None) => {
                    let mut sheets = 0;
                    for id in references(&message, 1) {
                        let sheet = objects.get(&id).ok_or("Missing Numbers sheet")?;
                        // 表单页（类型 3）只是已有工作表的数据录入视图，不重复输出。
                        if sheet.message_type() == 3 {
                            hidden.push(id);
                        } else if sheet.message_type() != table::TYPE_SHEET {
                            return Err("Invalid Numbers sheet reference".into());
                        } else if Message::decode(sheet.payload())?.varint(25) == Some(1) {
                            hidden.push(id);
                        } else {
                            sheets += 1;
                        }
                    }
                    count = Some(sheets);
                    Kind::Numbers
                }
                (None, Some(show)) => {
                    let show = Message::decode(show.payload())?;
                    let tree = show
                        .bytes(keynote::show_field::SLIDE_TREE)
                        .and_then(decode_nested)
                        .ok_or("file_type_unsupported: Unsupported Keynote slide tree")?;
                    let mut visible = 0;
                    let mut nodes = references(&tree, keynote::slide_tree_field::SLIDES).peekable();
                    if nodes.peek().is_none() {
                        return Err(
                            "file_type_unsupported: Unsupported or empty Keynote slide tree".into(),
                        );
                    }
                    for id in nodes {
                        let node = objects
                            .get(&id)
                            .filter(|o| o.message_type() == keynote::TYPE_SLIDE_NODE)
                            .ok_or("Missing Keynote slide node")?;
                        if Message::decode(node.payload())?.varint(keynote::node_field::SKIPPED)
                            != Some(1)
                        {
                            visible += 1;
                        }
                    }
                    count = Some(visible);
                    Kind::Keynote
                }
                _ => return Err("Ambiguous iWork document references".into()),
            }
        }
        _ => return Err("Invalid iWork document root".into()),
    };
    let language = metadata::super_field(kind).and_then(|field| {
        style::string_at(&message, &[field, metadata::tsa_field::DOCUMENT_LANGUAGE])
    });
    Ok((
        kind,
        json!({"suffix": kind.extension(), "count": count, "hidden": hidden, "language": language}),
    ))
}

// 只传递原始绘制对象、归属和几何，文本框与表格共用对象 ID，不对视图顺序作假设。
fn elements(doc: &Document) -> Value {
    let mut result = json!({});
    for item in doc.elements() {
        let g = item.geometry;
        let page = match item.placement {
            Placement::Floating { page } => Some(page),
            _ => None,
        };
        let media = item.media.as_ref();
        result[item.identifier.get().to_string()] = json!({
            "kind": item.kind.as_str(), "parent": item.parent, "page": page, "text": item.text,
            "x": g.x, "y": g.y, "width": g.width, "height": g.height, "children": item.children,
            "data": media.and_then(|m| m.data), "poster": media.and_then(|m| m.poster),
        });
    }
    result
}

// 图表的私有数据网格保持行列方向，未知值保留空位，避免后续数据错列。
fn chart_data(doc: &Document) -> Value {
    let mut charts = json!({});
    for chart in doc.charts() {
        let grid = chart.grid;
        let rows: Vec<_> = grid
            .rows
            .iter()
            .map(|row| {
                row.iter()
                    .map(|v| match v {
                        GridValue::Unknown => String::new(),
                        _ => v.to_text(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        charts[chart.identifier.get().to_string()] =
            json!({"columns": grid.column_names, "labels": grid.row_names, "rows": rows});
    }
    charts
}

// 仅保留可见幻灯片的自有对象，标题和正文占位符必须在该页启用。
fn slides(doc: &Document) -> Vec<Value> {
    doc.slides()
        .into_iter()
        .filter(|slide| !slide.skipped)
        .map(|slide| {
            let title = slide.title.filter(|p| p.shown);
            json!({
                "title": title.map(|p| p.identifier),
                "number": slide.slide_number.map(|p| p.identifier),
                "drawables": slide.drawables, "notes": slide.notes
            })
        })
        .collect()
}

// 只在库的只读视图中移除 Tables 的目录提示，防止含表格的 Pages / Keynote 被判为 Numbers。
// 所有组件仍通过原始对象 ID 引用，外部包名和原始文件均不改写。
fn decode(mut entries: Vec<(String, Vec<u8>)>, metadata_only: bool) -> Result<String, String> {
    check_streams(&entries)?;
    for (name, _) in &mut entries {
        if name.starts_with("Index/Tables/") {
            name.drain(.."Index/".len());
        }
    }
    let doc = Document::from_package(Package {
        entries,
        ..Default::default()
    })
    .map_err(|e| e.to_string())?;
    if doc.objects().count() > 250_000 {
        return Err("resource_limit: Too many iWork objects".into());
    }
    let (kind, mut result) = directory(&doc)?;
    if metadata_only {
        return Ok(result.to_string());
    }
    if doc.kind() != kind {
        return Err("iWork streams conflict with the document root".into());
    }
    result["tables"] = tables::tables(&doc)?;
    result["text"] = text::text(&doc)?;
    result["elements"] = elements(&doc);
    result["charts"] = chart_data(&doc);
    result["media"] = json!({});
    for file in doc.data_files() {
        if let Some(path) = file.entry_name() {
            result["media"][file.identifier.to_string()] = Value::String(path);
        }
    }
    match kind {
        Kind::Keynote => {
            let slides = slides(&doc);
            if Some(slides.len() as u64) != result["count"].as_u64() {
                return Err("Missing Keynote slide contents".into());
            }
            result["slides"] = Value::Array(slides);
        }
        Kind::Numbers => {
            let sheets: Vec<_> = doc.sheets().into_iter().map(|sheet|
                json!({"name": sheet.name, "id": sheet.identifier, "drawables": sheet.drawables})
            ).collect();
            result["sheets"] = Value::Array(sheets);
        }
        _ => {}
    }
    Ok(result.to_string())
}

// 在无 GIL 的阶段解码自有字节，统一把损坏的输入映射为可处理的文档异常。
#[pyfunction]
pub(crate) fn iwork_read(
    py: Python<'_>,
    entries: Vec<(String, Vec<u8>)>,
    metadata_only: bool,
) -> PyResult<String> {
    py.detach(move || std::panic::catch_unwind(|| decode(entries, metadata_only)))
        .map_err(|_| PyValueError::new_err("Invalid iWork object graph"))?
        .map_err(PyValueError::new_err)
}
