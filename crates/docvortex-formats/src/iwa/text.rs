//! 读取 iWork 共用的 TSWP 文字存储与属性，保留源 UTF-16 索引供 Python 顺序投影。

use iwork::pb::{Message, Value as Field, decode_nested};
use iwork::{Document, Kind, TYPE_STORAGE, drawable, pages, style, text as tswp};
use serde_json::{Value, json};
use std::collections::HashMap;

// 返回属性表中每个起点及其对象，空对象在字符样式中意味着样式到此终止。
fn attributes(storage: &Message, field: u32) -> Vec<(u64, Option<u64>)> {
    let Some(table) = storage.bytes(field).and_then(decode_nested) else {
        return vec![];
    };
    if field == 6 {
        tswp::para_data(&table)
    } else if let Some(spec) = tswp::table(field) {
        tswp::entry_indices(&table, spec.anchoring)
    } else {
        vec![]
    }
}

// 样式按对象单独传递，避免长文档为每个片段重复展开继承链与链接。
fn style_record(archive: &Message, kind: u32) -> Value {
    let mut result = json!({"parent":style::reference_at(archive, style::PARENT)});
    if kind == style::TYPE_LIST_STYLE {
        let kinds: Vec<_> = archive
            .all(11)
            .filter_map(|v| match v {
                Field::Varint(n) => Some(*n),
                _ => None,
            })
            .take(32)
            .collect();
        if !kinds.is_empty() {
            result["labels"] = json!(kinds);
        }
    } else {
        if let Some(name) = style::string_at(archive, style::STYLE_IDENTIFIER)
            .filter(|name| name.contains("paragraphstyle-"))
            .or_else(|| style::string_at(archive, style::NAME))
        {
            result["name"] = json!(name);
        }
        if let Some(properties) = archive.bytes(11).and_then(decode_nested) {
            for (id, name) in [
                (1, "bold"),
                (2, "italic"),
                (10, "script"),
                (11, "underline"),
                (12, "strikethrough"),
            ] {
                if let Some(value) = properties.varint(id) {
                    result[name] = json!(value);
                }
            }
        }
    }
    result
}

// 只有父对象显式显示题注且双向引用一致，才开放对应的题注文字。
fn visible_captions(doc: &Document, captions: &HashMap<u64, (u64, u64)>) -> Value {
    let mut result = json!({});
    if captions.is_empty() {
        return result;
    }
    for (_, object) in doc.objects() {
        let Some(&(caption, storage)) = captions.get(&object.identifier) else {
            continue;
        };
        let Some(archive) = decode_nested(object.payload()) else {
            continue;
        };
        let Some(mut path) = drawable::drawable_path(&archive) else {
            continue;
        };
        path.push(drawable::field::CAPTION_HIDDEN);
        if style::reference_at(&archive, &path) != Some(0) {
            continue;
        }
        path.pop();
        path.extend([drawable::field::CAPTION, 1]);
        if style::reference_at(&archive, &path) == Some(caption) {
            result[object.identifier.to_string()] = json!(storage);
        }
    }
    result
}

// 只取段落、字符、列表、链接和可定位附件。脚注位置和正文对象不展开成文本副本。
pub(super) fn text(doc: &Document) -> Result<Value, String> {
    let mut result = json!({"storages":{}, "styles":{}, "links":{}, "contents":{}});
    let mut attachments = HashMap::new();
    let mut notes = HashMap::new();
    let mut captions = HashMap::new();
    for (_, obj) in doc.objects() {
        let kind = obj.message_type();
        if !matches!(
            kind,
            2003 | 2241
                | pages::TYPE_TOC_INFO
                | drawable::TYPE_CAPTION_INFO
                | pages::TYPE_FOOTNOTE_REFERENCE
                | iwork::document::TYPE_HYPERLINK_FIELD
        ) && style::StyleKind::from_message_type(kind).is_none()
        {
            continue;
        }
        let archive = Message::decode(obj.payload())?;
        let id = obj.identifier;
        match kind {
            2003 | 2241 => {
                // 目录附件将普通绘图附件放在 super 字段中，所指对象另有已排好的目录文字。
                let path: &[u32] = if kind == 2003 { &[1, 1] } else { &[1, 1, 1] };
                if let Some(target) = style::reference_at(&archive, path) {
                    attachments.insert(id, target);
                }
            }
            pages::TYPE_TOC_INFO | drawable::TYPE_CAPTION_INFO => {
                let storage = style::reference_at(&archive, &[1, 4, 1])
                    .or_else(|| style::reference_at(&archive, &[1, 2, 1]));
                if let Some(target) = storage {
                    if kind == pages::TYPE_TOC_INFO {
                        result["contents"][id.to_string()] = json!(target);
                    } else if archive.varint(3) == Some(1)
                        && let Some(parent) = style::reference_at(&archive, &[1, 1, 1, 2, 1])
                    {
                        captions.insert(parent, (id, target));
                    }
                }
            }
            pages::TYPE_FOOTNOTE_REFERENCE => {
                if let Some(target) = style::reference_at(&archive, &[2, 1]) {
                    notes.insert(id, target);
                }
            }
            iwork::document::TYPE_HYPERLINK_FIELD => {
                if let Some(url) = style::string_at(&archive, &[2]) {
                    result["links"][id.to_string()] = Value::String(url);
                }
            }
            _ => result["styles"][id.to_string()] = style_record(&archive, kind),
        }
    }
    for (_, obj) in doc
        .objects()
        .filter(|(_, obj)| obj.message_type() == TYPE_STORAGE)
    {
        let storage = Message::decode(obj.payload())?;
        // 表格单元格与页眉页脚有各自的读取入口，不能混入正文。
        if matches!(storage.varint(1), Some(1 | 5)) {
            continue;
        }
        let mut data = json!({"text": tswp::read(&storage)});
        for (field, key) in [
            (5, "paragraph"),
            (6, "depth"),
            (7, "list"),
            (8, "character"),
            (9, "attachments"),
            (11, "link"),
            (16, "notes"),
            (22, "deleted"),
        ] {
            let mut entries = attributes(&storage, field);
            if field == 9 || field == 16 {
                let targets = if field == 9 { &attachments } else { &notes };
                for (_, id) in &mut entries {
                    *id = id.and_then(|value| targets.get(&value).copied());
                }
            }
            if !entries.is_empty() {
                data[key] = json!(entries);
            }
        }
        result["storages"][obj.identifier.to_string()] = data;
    }
    if doc.kind() == Kind::Pages {
        let structure = doc.structure().ok_or("Missing Pages document structure")?;
        result["layout"] = Value::Bool(structure.mode == pages::Mode::PageLayout);
        result["captions"] = visible_captions(doc, &captions);
        result["body"] = json!(structure.body_storage);
        result["sections"] = json!(
            structure
                .sections
                .iter()
                .map(|section| section.start)
                .collect::<Vec<_>>()
        );
        result["threads"] = Value::Array(
            structure
                .threads
                .iter()
                .map(|thread| json!({"storage": thread.storage, "boxes": thread.boxes}))
                .collect(),
        );
    }
    Ok(result)
}
