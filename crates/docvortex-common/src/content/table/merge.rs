//! 在临时树上进行无副作用的跨页表格拼接，所有验证成功后才返回新块。
use super::{
    mapping::{ColumnMapping, align},
    *,
};
use crate::{
    content::text::{is_hyphen_at_line_end, resolve_text_line_boundary},
    postprocess::raw::{arr, kind, remove},
};
use serde_json::Value;
use std::collections::HashSet;

/// 代码、数学对象及不可透传的标签将文字拼接截断。
fn opaque(doc: &Markup, id: NodeId) -> bool {
    let b = &doc[id];
    matches!(
        b.attr("data-block-type"),
        Some("equation" | "code" | "code_body" | "algorithm" | "algorithm_body")
    ) || b.attrs.contains_key("data-docvortex-latex")
        || b.attrs.contains_key("data-formula-display")
        || b.has_class("docvortex-math")
}
/// 只深入透明的行内标记，返回连续边缘文本与最外端文本节点。
fn boundary_text(doc: &Markup, cell: NodeId, from_end: bool) -> (String, Option<NodeId>) {
    if opaque(doc, cell) {
        return (String::new(), None);
    }
    let mut stack = vec![cell];
    let mut parts = vec![];
    while let Some(n) = stack.pop() {
        let b = &doc[n];
        match b.name.as_str() {
            "#text" => {
                if !b.value.is_empty() {
                    parts.push(n)
                }
                continue;
            }
            "#comment" => continue,
            "a" | "abbr" | "b" | "bdi" | "bdo" | "big" | "cite" | "del" | "em" | "font" | "i"
            | "ins" | "mark" | "s" | "small" | "span" | "strike" | "strong" | "sub" | "sup"
            | "u"
                if !opaque(doc, n) => {}
            _ if n == cell => {}
            _ => break,
        }
        if from_end {
            stack.extend(b.children.iter().copied())
        } else {
            stack.extend(b.children.iter().rev().copied())
        }
    }
    let last = parts.first().copied();
    if from_end {
        parts.reverse()
    }
    (
        parts.into_iter().map(|i| doc[i].value.as_str()).collect(),
        last,
    )
}
/// 合并单元格的行内内容，断词时只删除紧靠边缘的连字符。
fn append_cell(doc: &mut Markup, target: NodeId, source: NodeId) {
    let (a, last) = boundary_text(doc, target, true);
    let (b, _) = boundary_text(doc, source, false);
    if !a.is_empty() && !b.is_empty() && !a.ends_with(is_space) && !b.starts_with(is_space) {
        let (processed, separator) = resolve_text_line_boundary(&a, &b);
        if let Some(n) = last
            && is_hyphen_at_line_end(&a)
            && a.char_indices()
                .next_back()
                .is_some_and(|(last, _)| &a[..last] == processed)
        {
            doc[n].value.pop();
        }
        if !separator.is_empty() {
            doc.append_text(target, separator);
        }
    }
    for child in doc[source].children.clone() {
        doc.relocate(child, target, None);
    }
}
/// 判断空白格是否实际承载非文本对象。
fn meaningful(doc: &Markup, id: NodeId) -> bool {
    !doc.text(id, "", true).is_empty() || has_media(doc, id)
}
/// 用规范跨度回写单元格，单行省略冗余属性。
fn set_height(doc: &mut Markup, id: NodeId, h: usize) {
    if h > 1 {
        doc[id].attrs.insert("rowspan".into(), h.to_string());
    } else {
        doc[id].attrs.remove("rowspan");
    }
}
/// 上页已占用的范围与本页空跨行格交叠时，保留后者尚未被覆盖的尾段。
fn clip_blanks(doc: &mut Markup, rows: &[NodeId], previous: &Grid) -> Option<()> {
    if previous.tail.is_empty() || rows.is_empty() {
        return Some(());
    }
    let count = previous.rows.len();
    let layout = scan(doc, rows, None, None)?;
    let mut deleted = vec![];
    let mut moved = vec![];
    for c in layout.rows.iter().flatten() {
        let n = c.node?;
        if c.until - c.row <= 1 || c.start == c.end || meaningful(doc, n) {
            continue;
        }
        let mut until = c.until;
        let mut col = c.start;
        for owner in &previous.tail {
            if owner.end <= col || owner.start > col {
                continue;
            }
            until = until.min(owner.until - count);
            col = owner.end;
            if col >= c.end {
                break;
            }
        }
        if col < c.end || until <= c.row || until < c.until && until >= rows.len() {
            continue;
        }
        deleted.push(n);
        if until < c.until {
            moved.push((until, c.start, n));
            set_height(doc, n, c.until - until);
        }
    }
    for n in deleted {
        doc.detach(n)
    }
    moved.sort_by_key(|c| std::cmp::Reverse((c.0, c.1)));
    for (row, start, n) in moved {
        let grid = scan(doc, &rows[..=row], None, None)?;
        let before = grid.rows[row]
            .iter()
            .find(|c| c.start >= start)
            .and_then(|c| c.node);
        doc.relocate(n, rows[row], before).then_some(())?;
    }
    Some(())
}
/// 将完整标记区间内的第一行单元格迁移到上页相同边界的单元格。
fn apply_flags(
    doc: &mut Markup,
    rows: &mut Vec<NodeId>,
    split: usize,
    grid: &Grid,
    flags: &[(usize, usize)],
) -> Option<()> {
    if flags.is_empty() {
        return Some(());
    }
    let owners = &grid.segments[split - 1];
    let mut targets = HashSet::new();
    for c in &grid.rows[split] {
        if !flags
            .iter()
            .any(|&(start, end)| start <= c.start && c.end <= end)
        {
            continue;
        }
        let Some(slot) = owners.iter().find(|s| s.start == c.start && s.end == c.end) else {
            continue;
        };
        let target = slot.owner.node?;
        let source = c.node?;
        if !targets.insert(target) {
            continue;
        }
        if meaningful(doc, source) {
            append_cell(doc, target, source)
        }
        set_height(doc, target, c.until - slot.owner.row);
        doc.detach(source);
    }
    if !targets.is_empty()
        && !doc[rows[split]]
            .children
            .iter()
            .any(|&n| matches!(doc[n].name.as_str(), "td" | "th"))
    {
        for c in grid.rows[..split].iter().flatten() {
            let n = c.node?;
            let h = span(doc, n, "rowspan")?;
            if h > split - c.row {
                set_height(doc, n, h - 1)
            }
        }
        doc.detach(rows.remove(split));
    }
    Some(())
}
/// 合并后的表格继承首段表题和末段脚注，脚注索引紧跟所有已有子块。
fn replace_content(previous: &Value, current: &Value, html: String) -> Option<Value> {
    let mut output = previous.clone();
    let items = output["content"].as_array_mut()?;
    items.retain(|b| kind(b) != "table_footnote");
    let body = items.iter_mut().find(|b| kind(b) == "table_body")?;
    body["content"] = html.into();
    let mut next = if body["index"].is_i64() {
        items.iter().filter_map(|v| v["index"].as_i64()).max()
    } else {
        None
    };
    for note in arr(&current["content"])
        .iter()
        .filter(|b| kind(b) == "table_footnote")
    {
        let mut copy = note.clone();
        remove(&mut copy, "_cross_page");
        if let Some(index) = next {
            next = Some(index.checked_add(1)?)
        }
        copy["index"] = next.unwrap_or(0).into();
        items.push(copy);
    }
    Some(output)
}
/// 对已确认的多页表格保留当前原始列至累计表的映射，供下页投影。
pub fn merge_table_content_with_columns(
    previous: &Value,
    current: &Value,
    previous_columns: Option<&ColumnMapping>,
    check_relationship: bool,
) -> Option<(Value, ColumnMapping)> {
    for b in [previous, current] {
        if kind(b) != "table"
            || arr(&b["content"]).iter().any(|c| {
                matches!(kind(c), "table_caption" | "table_footnote")
                    && c["anchor"]
                        .as_str()
                        .is_some_and(|s| !s.trim_matches(is_space).is_empty())
            })
        {
            return None;
        }
    }
    if check_relationship && !document::related(current, previous) {
        return None;
    }
    let (mut left, mut right) = (document::state(previous)?, document::state(current)?);
    if check_relationship && !can_merge_by_structure(&right, &left, None, None) {
        return None;
    }
    let head = data_start(&left, &right);
    if head >= right.rows.len() {
        return None;
    }
    let (a, b) = align(&mut left, &mut right, head)?;
    let source = if let Some(earlier) = previous_columns {
        earlier.compose(&a)?
    } else {
        a
    };
    let flags = source.flags(&current["cell_merge"]).unwrap_or_default();
    let width = source.target_columns;
    let mut old = scan(&left.doc, &left.rows, None, Some(width))?;
    old.tail.sort_by_key(|c| c.start);
    let incoming = &right.rows[head..];
    clip_blanks(&mut right.doc, incoming, &old)?;
    let split = left.rows.len();
    for &row in incoming {
        let id = left.doc.import(left.tbody, &right.doc, row);
        left.rows.push(id);
    }
    let combined = scan(&left.doc, &left.rows, None, Some(width))?;
    apply_flags(&mut left.doc, &mut left.rows, split, &combined, &flags)?;
    if !flags.is_empty() {
        scan(&left.doc, &left.rows, None, Some(width))?;
    }
    let table = replace_content(previous, current, left.doc.html(ROOT))?;
    Some((table, b))
}
/// 公共双表接口检查续表关系再合并，证据不足时不改变输入。
pub fn merge_table_content(previous: &Value, current: &Value) -> Option<Value> {
    merge_table_content_with_columns(previous, current, None, true).map(|(table, _)| table)
}
