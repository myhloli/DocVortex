//! 将三类 iWork 共享的表格对象投影为只含有效单元格的稀疏记录。

use iwork::Document;
use iwork::formula::{Axis::Absolute, Formula, Site, node};
use iwork::pb::{Message, Value as Field, decode_nested};
use iwork::table::{self, Cell, CellValue, DataList, Extent, TableInfo, cell_type};
use serde_json::{Value, json};
use std::collections::HashSet;

// 与 Python Office 的 MAX_GRID_SLOTS 一致，必须在上游为行列分配向量前校验。
const MAX_GRID_SLOTS: u64 = 4_000_000;

// 富文本经字典项和载荷对象两次间接引用正文，按上游实际拼接的 UTF-8 字节收费。
fn rich_text_bytes(doc: &Document, list: &DataList, key: u32) -> Option<usize> {
    let payload = doc.archive(list.entries.get(&key)?.rich_text?).ok()?;
    let storage = doc.archive(table::reference(payload.bytes(1)?)?).ok()?;
    Some(iwork::text::read(&storage).len())
}

// doc.tables() 会为每格复制字典文本。先用同一套分块和记录解码器按实际引用累计预算。
fn check_tiles(
    doc: &Document,
    store: &Message,
    rows: u64,
    columns: u64,
    text_budget: &mut usize,
    storage_budget: &mut usize,
) -> Result<(), String> {
    let Some(tiles) = store.bytes(3).and_then(decode_nested) else {
        return Ok(());
    };
    let list = |field| {
        store
            .bytes(field)
            .and_then(table::reference)
            .and_then(|id| doc.archive(id).ok())
            .map(|msg| DataList::decode(&msg))
            .unwrap_or_default()
    };
    let strings = list(4);
    let rich = list(17);
    let tile_size = tiles.varint(2).unwrap_or(256);
    let mut seen = HashSet::new();
    let mut slots = rows * columns;
    for entry in tiles.all(1) {
        let Field::Bytes(raw) = entry else {
            return Err("Invalid iWork tile reference".into());
        };
        let entry = Message::decode(raw)?;
        let id = entry
            .bytes(2)
            .and_then(table::reference)
            .ok_or("Missing iWork table tile")?;
        if !seen.insert(id) {
            return Err("Duplicate iWork table tile".into());
        }
        let (_, tile) = doc
            .object(id)
            .filter(|(_, o)| o.message_type() == table::TYPE_TILE)
            .ok_or("Missing iWork table tile")?;
        let tile = Message::decode(tile.payload())?;
        let base = entry
            .varint(1)
            .unwrap_or(0)
            .checked_mul(tile_size)
            .ok_or("Invalid iWork tile position")?;
        for row in tile.all(5) {
            let Field::Bytes(raw) = row else { continue };
            let info = Message::decode(raw)?;
            let (Some(data), Some(offsets)) = (info.bytes(6), info.bytes(7)) else {
                continue; // 旧存储沿用原有的不支持格式诊断。
            };
            let row = base
                .checked_add(info.varint(1).unwrap_or(0))
                .ok_or("Invalid iWork row")?;
            // 偏移表可含空列，不能直接按模型列数截断。
            if offsets.len() / 2 > MAX_GRID_SLOTS as usize {
                return Err("resource_limit: iWork row offset limit exceeded".into());
            }
            let wide = tile.varint(8).unwrap_or(0) != 0 || info.varint(8).unwrap_or(0) != 0;
            for (column, bytes) in table::row_cells(data, offsets, wide).into_iter().flatten() {
                if row >= rows || column as u64 >= columns || slots == 0 {
                    return Err("Invalid iWork cell coordinates".into());
                }
                slots -= 1;
                // decode_cell 会保留记录尾部，跨表共享同一分块也会产生独立副本。
                *storage_budget = storage_budget
                    .checked_sub(bytes.len())
                    .ok_or("resource_limit: iWork table storage exceeds the document limit")?;
                let Ok(record) = table::decode_cell(bytes) else {
                    continue;
                };
                let size = match record.cell_type {
                    cell_type::TEXT => record
                        .string_id
                        .and_then(|key| strings.string(key))
                        .map(str::len),
                    cell_type::RICH_TEXT => record
                        .rich_id
                        .and_then(|key| rich_text_bytes(doc, &rich, key)),
                    _ => None,
                };
                *text_budget = text_budget
                    .checked_sub(size.unwrap_or(0))
                    .ok_or("resource_limit: iWork table text exceeds the document limit")?;
            }
        }
    }
    Ok(())
}

// 按实际表格引用累计尺寸，避免多个图形反复引用同一份超大表模型。
fn check_models(doc: &Document, mut text_budget: usize) -> Result<HashSet<u64>, String> {
    let mut titles = HashSet::new();
    let mut remaining = MAX_GRID_SLOTS;
    let mut storage_budget = super::MAX_IWA_BYTES;
    for (_, object) in doc
        .objects()
        .filter(|(_, o)| o.message_type() == table::TYPE_TABLE_INFO)
    {
        let info = Message::decode(object.payload())?;
        let (_, model) = info
            .bytes(2)
            .and_then(table::reference)
            .and_then(|id| doc.object(id))
            .filter(|(_, obj)| obj.message_type() == table::TYPE_TABLE_MODEL)
            .ok_or("Missing iWork table model")?;
        let model = Message::decode(model.payload())?;
        let store = model
            .bytes(4)
            .and_then(decode_nested)
            .ok_or("Missing iWork table data store")?;
        // 上游会为每张表单独解码字典，同一份字典被多张表共享时按引用次数计费。
        for field in [4, 5, 6, 17, 21, 22] {
            if let Some(id) = store.bytes(field).and_then(table::reference) {
                let (_, list) = doc.object(id).ok_or("Missing iWork table data list")?;
                storage_budget = storage_budget
                    .checked_sub(list.payload().len())
                    .ok_or("resource_limit: iWork table storage exceeds the document limit")?;
            }
        }
        let rows = model.varint(6).unwrap_or(0);
        let columns = model.varint(7).unwrap_or(0);
        if rows.max(1) > remaining / columns.max(1) {
            return Err("resource_limit: iWork table grid exceeds the document limit".into());
        }
        remaining -= rows.max(1) * columns.max(1);
        check_tiles(
            doc,
            &store,
            rows,
            columns,
            &mut text_budget,
            &mut storage_budget,
        )?;
        if model.varint(22) == Some(1) {
            titles.insert(object.identifier);
        }
    }
    Ok(titles)
}

// 只传输隐藏的行列下标，保留原始坐标用于计算合并区域的可见跨度。
fn hidden(extents: &[Extent]) -> Vec<usize> {
    extents
        .iter()
        .enumerate()
        .filter_map(|(i, item)| item.hidden().then_some(i))
        .collect()
}

// 早期 IWA 用两个绝对单元格和冒号表达合并区域，iwork 0.4 仅返回左上角。
fn legacy_merge(entry: &Field) -> Option<[usize; 4]> {
    let Field::Bytes(raw) = entry else {
        return None;
    };
    let formula = Formula::decode(&decode_nested(decode_nested(raw)?.bytes(2)?)?)?;
    let [a, b, colon, _] = formula.ast.nodes.as_slice() else {
        return None;
    };
    if (a.kind, b.kind, colon.kind) != (node::CELL_REFERENCE, node::CELL_REFERENCE, node::COLON) {
        return None;
    }
    let (start, end) = (a.reference()?, b.reference()?);
    let (Absolute(r), Absolute(c), Absolute(y), Absolute(x)) =
        (start.row, start.column, end.row, end.column)
    else {
        return None;
    };
    if start.table != end.table || r < 0 || c < 0 || y < r || x < c {
        return None;
    }
    Some([
        r as usize,
        c as usize,
        (y - r) as usize + 1,
        (x - c) as usize + 1,
    ])
}

// 仅当存在单格占位时补读旧版范围，其余沿用库给出的合并结果。
fn merged_ranges(doc: &Document, table: &TableInfo) -> Result<Vec<[usize; 4]>, String> {
    let mut ranges: Vec<_> = table
        .merges
        .iter()
        .filter(|m| m.rows != 1 || m.columns != 1)
        .map(|m| [m.row, m.column, m.rows, m.columns])
        .collect();
    if ranges.len() != table.merges.len() {
        let (_, model) = doc.object(table.model).ok_or("Missing iWork table model")?;
        if let Some(store) = Message::decode(model.payload())?
            .bytes(47)
            .and_then(decode_nested)
            .and_then(|owner| owner.bytes(2).and_then(decode_nested))
        {
            ranges.extend(store.all(3).filter_map(legacy_merge));
        }
    }
    Ok(ranges)
}

// 按当前数值槽读取单位和精度，忽略用户之前设置、当前已失效的格式。
fn numeric_cell(table: &TableInfo, cell: &Cell, value: table::Decimal) -> Value {
    let record = &cell.record;
    let format = record
        .format_id_in_current()
        .or_else(|| {
            record
                .applicable_format()
                .and_then(|slot| record.format_id_in(slot))
        })
        .and_then(|id| table.side_tables().formats.entries.get(&id))
        .and_then(|entry| entry.format.as_ref());
    let unit = match format.and_then(|f| f.varint(1)) {
        Some(258) => "%",
        Some(257) => format
            .and_then(|f| f.bytes(3))
            .and_then(|b| std::str::from_utf8(b).ok())
            .filter(|code| code.len() == 3 && code.bytes().all(|ch| ch.is_ascii_alphabetic()))
            .unwrap_or_default(),
        _ => "",
    };
    // 253 表示自动精度。十进制用字符串传输，避免 f64 改变价格和长整数。
    let places = format
        .filter(|f| matches!(f.varint(1), Some(256..=258)))
        .and_then(|f| f.varint(2))
        .filter(|&n| n <= 15);
    let text = if (-40..=32).contains(&value.exponent) {
        value.to_string()
    } else {
        format!("{}e{}", value.mantissa, value.exponent)
    };
    if places.is_none() && unit.is_empty() {
        json!([cell.row, cell.column, text])
    } else {
        json!([cell.row, cell.column, text, unit, places])
    }
}

// 一次解码全部表格，按 drawable ID 关联所属页，优先使用保存的公式结果。
pub(super) fn tables(doc: &Document) -> Result<Value, String> {
    let titles = check_models(doc, super::MAX_IWA_BYTES)?;
    let tables = doc.tables();
    let names = std::cell::OnceCell::new();
    let mut result = json!({});
    for (position, table) in tables.iter().enumerate() {
        let id = table.identifier.get();
        let mut cells = Vec::new();
        let mut unresolved = 0;
        for cell in table.cells() {
            let (row, col) = (cell.row, cell.column);
            if row >= table.rows || col >= table.columns {
                return Err("Invalid iWork cell coordinates".into());
            }
            cells.push(match &cell.value {
                CellValue::Number(n) | CellValue::Currency(n) => numeric_cell(table, cell, *n),
                CellValue::Date(seconds) if seconds.is_finite() => {
                    json!([row, col, seconds, "date"])
                }
                CellValue::Bool(value) => json!([row, col, if *value { "TRUE" } else { "FALSE" }]),
                CellValue::Empty if cell.record.formula_id.is_some() => {
                    unresolved += 1;
                    let Some(formula) = table.formula(row, col).filter(|f| f.validate().is_ok())
                    else {
                        continue;
                    };
                    let index = names.get_or_init(|| table::names(&tables));
                    let site = Site::new(index, Some(position), (col as i64, row as i64));
                    json!([row, col, formula.text(site)])
                }
                CellValue::Empty | CellValue::Span => continue,
                CellValue::Date(_) | CellValue::Unknown(_) => {
                    unresolved += 1;
                    continue;
                }
                value => json!([row, col, value.to_text()]),
            });
        }
        let merges = merged_ranges(doc, table)?;
        result[id.to_string()] = json!({
            "name":table.name, "show_name":titles.contains(&id),
            "rows":table.rows, "columns":table.columns, "cells":cells, "merges":merges,
            "header_rows":table.header_rows, "header_columns":table.header_columns,
            "hidden_rows":hidden(&table.row_extents), "hidden_columns":hidden(&table.column_extents),
            "problem":table.problems.first(), "unresolved":unresolved,
        });
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 以小预算验证同一字符串每次出现都要计费，避免在测试里构造超大文档。
    #[test]
    fn shared_text_is_charged_per_cell() {
        let mut doc = Document::new_spreadsheet("Sheet", "Q1", 2, 1).unwrap();
        let text = "重复";
        let mut table = doc.table_mut("Q1").unwrap();
        table.set("A1", text).unwrap();
        table.set("A2", text).unwrap();
        assert!(check_models(&doc, 2 * text.len()).is_ok());
        assert!(
            check_models(&doc, 2 * text.len() - 1)
                .unwrap_err()
                .starts_with("resource_limit:")
        );
    }

    // 即使表格很小，重复引用同一分块也不能让上游重复追加整块单元格。
    #[test]
    fn duplicate_tiles_are_rejected_before_expansion() {
        let doc = Document::new_spreadsheet("Sheet", "Q1", 2, 1).unwrap();
        let model = doc.archive(doc.tables()[0].model).unwrap();
        let mut store = decode_nested(model.bytes(4).unwrap()).unwrap();
        let mut tiles = decode_nested(store.bytes(3).unwrap()).unwrap();
        tiles.append_in_order(1, tiles.get(1).unwrap().clone());
        store.set(3, Field::Bytes(tiles.encode()));
        let mut text = 100;
        let mut storage = 1024;
        assert_eq!(
            check_tiles(&doc, &store, 2, 1, &mut text, &mut storage).unwrap_err(),
            "Duplicate iWork table tile"
        );
    }

    // 两张表各自合法，重复展开同一份非文本记录也必须消耗同一份文档预算。
    #[test]
    fn shared_tile_records_are_charged_across_tables() {
        let mut doc = Document::new_spreadsheet("Sheet", "Q1", 1, 1).unwrap();
        doc.table_mut("Q1").unwrap().set("A1", true).unwrap();
        let model = doc.archive(doc.tables()[0].model).unwrap();
        let store = decode_nested(model.bytes(4).unwrap()).unwrap();
        let mut text = 0;
        let mut storage = 1024;
        check_tiles(&doc, &store, 1, 1, &mut text, &mut storage).unwrap();
        let mut one_table = 1024 - storage;
        check_tiles(&doc, &store, 1, 1, &mut text, &mut one_table).unwrap();
        assert_eq!(one_table, 0);
        assert!(
            check_tiles(&doc, &store, 1, 1, &mut text, &mut one_table)
                .unwrap_err()
                .starts_with("resource_limit:")
        );
    }
}
