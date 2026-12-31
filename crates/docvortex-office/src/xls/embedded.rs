//! DOC、PPT 内嵌的 Excel.Chart 和 MSGraph 数据表。
use super::*;
use docvortex_schema::ErrorKind;
use std::collections::BTreeSet;

/// 只选择有数据的行和列，先检查外积，再处理 Graph 中的排除信息。
fn occupied(sheet: &Sheet) -> Result<Option<Selection>> {
    if sheet.cells.is_empty() {
        return Ok(None);
    }
    let rows: BTreeSet<_> = sheet.cells.keys().map(|p| (p.0, p.0)).collect();
    let cols: BTreeSet<_> = sheet.cells.keys().map(|p| (p.1, p.1)).collect();
    if rows.len().saturating_mul(cols.len()) > ole::MAX_GRID_SLOTS {
        return Err(over(format!(
            "workbook extent exceeds max_grid_slots={}",
            ole::MAX_GRID_SLOTS
        )));
    }
    Ok(Some(Selection {
        index: 0,
        rows: rows.into_iter().collect(),
        cols: cols.into_iter().collect(),
    }))
}
/// 使用本工作簿的投影器，图表不触发文本单元格降级。
fn render(sheet: &Sheet, source: Selection) -> Result<Option<String>> {
    let value =
        Projection::new(true).chart(sheet, &Visuals::default(), source.chart((0, 0), 0, None))?;
    Ok(value.and_then(|(_, _, v)| v["content"].as_str().map(String::from)))
}
/// 活动图表优先，只有一张可见数据表且缺少明确引用时才按实际范围恢复。
fn excel(data: &[u8]) -> Result<Option<String>> {
    let mut book = Workbook::read(data, &HashMap::new())?;
    let mut visible = book
        .charts
        .iter_mut()
        .filter(|s| !s.hidden)
        .collect::<Vec<_>>();
    let chosen = visible
        .iter()
        .position(|s| book.active == Some(s.order))
        .or_else(|| (visible.len() == 1).then_some(0));
    let source = chosen.and_then(|idx| visible[idx].source.take());
    let (key, selection) = if let Some(source) = source {
        (source.index, source)
    } else {
        let mut it = book
            .sheets
            .iter()
            .filter(|(_, s)| !s.sheet.hidden && !s.sheet.cells.is_empty());
        let Some((&idx, w)) = it.next() else {
            return Ok(None);
        };
        if it.next().is_some() {
            return Ok(None);
        }
        let Some(selection) = occupied(&w.sheet)? else {
            return Ok(None);
        };
        (idx, selection)
    };
    book.prepare()?;
    if let Some(w) = book.sheets.get(&key) {
        render(&w.sheet, selection)
    } else {
        Ok(None)
    }
}
/// Graph 的标签与格式编码不同于标准 BIFF SST，拒绝未定义标志和错误字符序列。
fn unicode(d: &[u8], short: bool) -> Option<String> {
    let (n, off) = if short {
        (*d.first()? as usize, 1)
    } else {
        (d.le16(0)? as usize, 2)
    };
    let flags = *d.get(off)?;
    if flags > 1 {
        return None;
    }
    let bytes = d.window(off + 1, n * (flags as usize + 1))?;
    let text = if flags == 1 {
        String::from_utf16(
            &bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|a| u16::from_le_bytes(*a))
                .collect::<Vec<_>>(),
        )
        .ok()?
    } else {
        if bytes
            .iter()
            .any(|b| matches!(b, 129 | 141 | 143 | 144 | 157))
        {
            return None;
        }
        binary::decode(bytes, 1252).into_owned()
    };
    Some(strings::clean(&text))
}
/// 包含区间为左闭右开，缺段或全空时沿用原有数据范围。
fn restrict(axis: &mut Vec<(i64, i64)>, bounds: &[u8]) {
    if bounds.is_empty() || !bounds.len().is_multiple_of(4) {
        return;
    }
    let keep: Vec<_> = axis
        .iter()
        .copied()
        .filter(|(v, _)| {
            bounds
                .as_chunks::<4>()
                .0
                .iter()
                .any(|r| (r.le16(0).unwrap() as i64..r.le16(2).unwrap() as i64).contains(v))
        })
        .collect();
    if !keep.is_empty() {
        *axis = keep
    }
}
/// 识别双 BOF 的 Microsoft Graph 记录流，在数据表标记出现后才接受值。
fn graph(data: &[u8]) -> Result<Option<String>> {
    let mut budget = Budget {
        source: "xls",
        count: 0,
    };
    let mut codes = HashMap::new();
    let mut mac = false;
    let mut count = 0;
    let mut table = false;
    let mut finished = false;
    let mut sheet = Sheet {
        title: "Data".into(),
        ..Default::default()
    };
    let (mut rows, mut cols) = (&[][..], &[][..]);
    for (_, r) in records(data, 0, false) {
        budget.charge(1)?;
        let d = r.data;
        if r.kind == BOF {
            count += 1;
            if count > 2
                || d.le16(0) != Some(0x680)
                || d.le16(2) != Some(if count == 1 { 5 } else { 0x8000 })
            {
                return Ok(None);
            }
            continue;
        }
        if count != 2 {
            if r.kind == 34 {
                mac = d.le16(0) == Some(1)
            } else if r.kind == 0x41e
                && let Some(id) = d.le16(0)
                && let Some(s) = unicode(&d[2..], false).filter(|v| !v.is_empty())
            {
                codes.insert(id, s);
            }
            continue;
        }
        if finished {
            continue;
        }
        match r.kind {
            EOF => finished = true,
            4178 => table = true,
            4179 => rows = d,
            4180 => cols = d,
            _ if table && d.len() >= 7 => {
                let row = d.le16(0).unwrap();
                let col = d.le16(2).unwrap();
                let id = d.le16(5).unwrap();
                if row >= 4000 || col >= 256 {
                    continue;
                }
                let text = match r.kind {
                    0x204 => unicode(&d[7..], true),
                    3 => d.f64_le(7).map(|n| {
                        number::number(
                            n,
                            codes
                                .get(&id)
                                .map(String::as_str)
                                .or_else(|| number::builtin(id)),
                            mac,
                        )
                    }),
                    1 => Some(String::new()),
                    _ => None,
                };
                if let Some(v) = text {
                    sheet.cells.insert((row as i64, col as i64), Cell::plain(v));
                }
            }
            _ => (),
        }
    }
    let Some(mut sel) = occupied(&sheet)? else {
        return Ok(None);
    };
    restrict(&mut sel.rows, rows);
    restrict(&mut sel.cols, cols);
    render(&sheet, sel)
}

/// 依据 BOF 版本选择 Excel 或 MSGraph，损坏的数据回到图片，资源超限原样上报。
pub fn embedded_chart(data: &[u8]) -> Result<Option<String>> {
    let result = match record(data, 0)
        .filter(|r| r.kind == BOF)
        .and_then(|r| r.data.le16(0))
    {
        Some(0x500 | 0x600) => excel(data),
        Some(0x680) => graph(data),
        _ => Ok(None),
    };
    result.or_else(|e| {
        if e.kind == ErrorKind::ResourceLimit {
            Err(e)
        } else {
            Ok(None)
        }
    })
}
/// 解开嵌入式 OLE 存储，仅读取两个约定的工作簿流。
pub fn storage_chart(data: &[u8]) -> Result<Option<String>> {
    let read = || -> Result<Vec<u8>> {
        let mut ole = Ole::open(data)?;
        if ole.contains("Workbook") {
            ole.read("Workbook")
        } else {
            ole.optional("Book")
        }
    };
    match read() {
        Ok(bytes) => embedded_chart(&bytes),
        Err(e) if e.kind == ErrorKind::ResourceLimit => Err(e),
        Err(_) => Ok(None),
    }
}
