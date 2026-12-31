//! 重复单元格和跨行占位。空的尾行与尾列不物化，表内重复格共享同一份内容。
use super::*;
use docvortex_common::assets::unescape_html;
use docvortex_core::spreadsheet_regions::{RegionInput, select_regions};
use std::fmt::Write;
const COVER: u32 = u32::MAX;
#[derive(Default)]
pub struct Grid {
    rows: Vec<Vec<u32>>,
    width: usize,
    header: usize,
    cells: Vec<Cell>,
    reserved: usize,
}
struct Cell {
    html: String,
    h: usize,
    w: usize,
}
#[derive(Clone, Copy)]
struct Bounds {
    top: usize,
    bottom: usize,
    left: usize,
    right: usize,
}
/// 读取统一网格限制。验证构建可在当前调用内注入更小的值。
fn max_slots() -> usize {
    limit("odf.table.MAX_GRID_SLOTS", crate::ole::MAX_GRID_SLOTS)
}
/// 所有网格尺寸错误共用固定版消息。
fn too_large() -> DocumentError {
    over(format!("max_grid_slots={}", max_slots()))
}
/// 先验证词法长度，避免过长十进制输入在转换前膨胀。
fn positive(n: Node<'_, '_>, key: &str) -> Result<usize> {
    let s = n.attr(TABLE, key).trim();
    let s = s.strip_prefix('+').unwrap_or(s);
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(1);
    }
    let max = max_slots();
    if s.len() > max.to_string().len() {
        return Err(too_large());
    }
    s.parse::<usize>()
        .ok()
        .filter(|&v| v <= max)
        .map(|v| v.max(1))
        .ok_or_else(too_large)
}
/// 投影 Python 默认 g 格式的六位有效数字和两位指数。
fn general(value: f64) -> String {
    if !value.is_finite() {
        return value.to_string().to_ascii_lowercase();
    }
    let raw = format!("{value:.5e}");
    let (mant, exp) = raw.split_once('e').unwrap();
    let exp = exp.parse::<i32>().unwrap();
    if !(-4..6).contains(&exp) {
        return format!(
            "{}e{exp:+03}",
            mant.trim_end_matches('0').trim_end_matches('.')
        );
    }
    let fixed = format!("{value:.prec$}", prec = (5 - exp) as usize);
    if fixed.contains('.') {
        fixed.trim_end_matches('0').trim_end_matches('.').into()
    } else {
        fixed
    }
}
/// 单元格没有可见 HTML 时才看类型化缓存，不执行公式。
fn value(n: Node<'_, '_>) -> String {
    let val = n.attr(OFFICE, "value");
    match n.attr(OFFICE, "value-type") {
        "percentage" => n
            .attribute((OFFICE, "value"))
            .unwrap_or("0")
            .trim()
            .parse::<f64>()
            .map(|v| format!("{}%", general(v * 100.)))
            .unwrap_or_default(),
        "currency" => format!("{} {}", val, n.attr(OFFICE, "currency"))
            .trim()
            .to_owned(),
        "float" => val
            .trim()
            .parse::<f64>()
            .map(general)
            .unwrap_or_else(|_| val.into()),
        "date" => n.attr(OFFICE, "date-value").into(),
        "time" => n.attr(OFFICE, "time-value").into(),
        "boolean" => if n.attr(OFFICE, "boolean-value").eq_ignore_ascii_case("true") {
            "TRUE"
        } else {
            "FALSE"
        }
        .into(),
        "string" => n.attr(OFFICE, "string-value").into(),
        _ => String::new(),
    }
}
/// HTML 结构中的图、公式、表、列表即使没有文字也有独立语义。
fn visible(s: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new("<[^>]+>").unwrap());
    let lower = s.to_ascii_lowercase();
    ["<img", "<eq", "<table", "<ul", "<ol"]
        .iter()
        .any(|v| lower.contains(v))
        || !unescape_html(&RE.replace_all(s, "")).trim().is_empty()
}
/// 表头标记向行分组透传，不能把子表的行提升到父表。
fn rows<'a, 'i>(n: Node<'a, 'i>, header: bool, out: &mut Vec<(Node<'a, 'i>, bool)>) {
    for c in n.children().filter(Node::is_element) {
        match c.tag() {
            (TABLE, "table-row") => out.push((c, header)),
            (TABLE, "table-header-rows") => rows(c, true, out),
            (TABLE, "table-rows" | "table-row-group") => rows(c, header, out),
            _ => (),
        }
    }
}
impl Grid {
    /// 矩形上界按增量计入整份文档，避免大量小表各自占满同一个预算。
    fn ensure(&mut self, r: usize, w: usize, b: &mut Budget) -> Result<()> {
        let height = self.rows.len().max(r + 1);
        let width = self.width.max(w);
        let total = height.saturating_mul(width.max(1));
        if total > max_slots() || total - self.reserved > max_slots().saturating_sub(b.slots) {
            return Err(too_large());
        }
        b.slots += total - self.reserved;
        self.reserved = total;
        self.width = width;
        if height > self.rows.len() {
            self.rows.resize_with(height, Vec::new)
        }
        if self.rows[r].len() < w {
            self.rows[r].resize(w, 0)
        }
        Ok(())
    }
    /// 获取逻辑占位符。未显式扩展到的列为空，覆盖格不包含正文。
    fn at(&self, r: usize, c: usize) -> u32 {
        self.rows
            .get(r)
            .and_then(|row| row.get(c))
            .copied()
            .unwrap_or(0)
    }
    /// 对共享模板编号解引用，覆盖格和空格均返回空。
    fn cell(&self, id: u32) -> Option<&Cell> {
        self.cells.get(id.wrapping_sub(1) as usize)
    }
    /// 一份模板只渲染一次，再按真实重复次数结算 UTF-8 膨胀量。
    pub fn read(p: &mut Parser<'_, '_, '_, '_>, table: Node<'_, '_>) -> Result<Self> {
        let mut g = Grid::default();
        let mut items = vec![];
        rows(table, false, &mut items);
        let mut r = 0usize;
        let mut empty = 0usize;
        for (row, header) in items {
            let repeat = positive(row, "number-rows-repeated")?;
            let mut templates = vec![];
            let mut keep = header;
            for c in row.children().filter(Node::is_element) {
                if c.tag() == (TABLE, "covered-table-cell") {
                    templates.push((COVER, positive(c, "number-columns-repeated")?));
                    continue;
                }
                if c.tag() != (TABLE, "table-cell") {
                    continue;
                }
                let n = positive(c, "number-columns-repeated")?;
                let h = positive(c, "number-rows-spanned")?;
                let w = positive(c, "number-columns-spanned")?;
                if h > max_slots() / w {
                    return Err(too_large());
                }
                let mut html = p.cell_html(c)?;
                if !visible(&html) {
                    html = escape_html(&value(c), true)
                }
                let bytes = html.len().saturating_mul(repeat * n - 1);
                let max = limit("odf.table.MAX_EXPANSION_TEXT_BYTES", 64 << 20);
                if bytes > max.saturating_sub(p.budget.copies) {
                    return Err(over(format!("max_expansion_text_bytes={max}")));
                }
                p.budget.copies += bytes;
                if html.trim().is_empty() && h == 1 && w == 1 {
                    templates.push((0, n));
                    continue;
                }
                keep = true;
                g.cells.push(Cell { html, h, w });
                templates.push((g.cells.len() as u32, n))
            }
            if !keep {
                empty = empty.saturating_add(repeat);
                continue;
            }
            r = r.saturating_add(empty);
            empty = 0;
            if r.saturating_add(repeat) > max_slots() / g.width.max(1) {
                return Err(too_large());
            }
            for _ in 0..repeat {
                g.ensure(r, 0, p.budget)?;
                let mut col = 0usize;
                let mut pending = 0usize;
                for &(id, n) in &templates {
                    if id == 0 {
                        pending = pending.saturating_add(n);
                        continue;
                    }
                    if pending != 0 {
                        col = col.saturating_add(pending);
                        g.ensure(r, col, p.budget)?;
                        pending = 0
                    }
                    if id == COVER {
                        for _ in 0..n {
                            if g.at(r, col) != COVER {
                                break;
                            }
                            col += 1
                        }
                        continue;
                    }
                    let cell = g.cell(id).unwrap();
                    let (h, w) = (cell.h, cell.w);
                    if n > max_slots().saturating_sub(col) / w {
                        return Err(too_large());
                    }
                    for _ in 0..n {
                        while g.at(r, col) == COVER {
                            col += 1
                        }
                        g.ensure(r + h - 1, col + w, p.budget)?;
                        for row in &mut g.rows[r..r + h] {
                            if row.len() < col + w {
                                row.resize(col + w, 0)
                            }
                            row[col..col + w].fill(COVER)
                        }
                        g.rows[r][col] = id;
                        col += w
                    }
                }
                r += 1;
                if header {
                    g.header = r
                }
            }
        }
        Ok(g)
    }
    /// 在给定闭区间内裁去没有内容和跨度的末尾行列，保留区域开头的空格。
    fn trim(&self, area: Bounds) -> Option<Bounds> {
        let mut last = None::<(usize, usize)>;
        let end = self.rows.len().checked_sub(1)?.min(area.bottom);
        for r in area.top..=end {
            let row = &self.rows[r];
            for (c, &id) in row.iter().enumerate().take(area.right + 1).skip(area.left) {
                if let Some(cell) = self.cell(id) {
                    let prev = last.unwrap_or_default();
                    last = Some((prev.0.max(r + cell.h - 1), prev.1.max(c + cell.w - 1)))
                }
            }
        }
        let (bottom, right) = last?;
        Some(Bounds {
            bottom: bottom.min(end),
            right,
            ..area
        })
    }
    /// 表格整体的可见范围允许为空。
    fn extent(&self) -> Option<Bounds> {
        self.trim(Bounds {
            top: 0,
            left: 0,
            bottom: self.rows.len().checked_sub(1)?,
            right: self.width.checked_sub(1)?,
        })
    }
    /// 被横向或纵向合并的列只由原点输出标签，其余空列仍有实际单元格。
    fn render(&self, area: Bounds, source_right: usize) -> String {
        let mut out = String::from("<table>");
        let mut section = "";
        for r in area.top..=area.bottom {
            let (group, tag) = if r < self.header {
                ("thead", "th")
            } else {
                ("tbody", "td")
            };
            if group != section {
                if !section.is_empty() {
                    let _ = write!(out, "</{section}>");
                }
                let _ = write!(out, "<{group}>");
                section = group
            }
            out.push_str("<tr>");
            for c in area.left..=area.right {
                // 合并原点可将裁剪后的逻辑宽度扩到选区以外，但外部占位和内容不随之恢复。
                let id = if c <= source_right { self.at(r, c) } else { 0 };
                if id == COVER {
                    continue;
                }
                let _ = write!(out, "<{tag}");
                let mut s = "";
                if let Some(cell) = self.cell(id) {
                    if cell.h > 1 {
                        let _ = write!(out, r#" rowspan="{}""#, cell.h);
                    }
                    if cell.w > 1 {
                        let _ = write!(out, r#" colspan="{}""#, cell.w);
                    }
                    s = &cell.html
                }
                let _ = write!(out, ">{s}</{tag}>");
            }
            out.push_str("</tr>")
        }
        let _ = write!(out, "</{section}></table>");
        out
    }
    /// 普通表格保留整体边界，不执行电子表格区域拆分。
    pub fn html(&self) -> Option<String> {
        self.extent().map(|v| self.render(v, v.right))
    }
    /// 单个无样式单元格回到文本块；图像、公式和标记继续使用表格语义。
    fn singleton(&self, a: Bounds) -> Option<String> {
        if a.top != a.bottom || a.left != a.right {
            return None;
        }
        let cell = self.cell(self.at(a.top, a.left))?;
        if cell.h > 1 || cell.w > 1 {
            return None;
        }
        static JOIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*</p>\s*<p>\s*").unwrap());
        static BR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<br\s*/?>").unwrap());
        let joined = JOIN.replace_all(&cell.html, "\n");
        let plain = BR
            .replace_all(&joined, "\n")
            .replace("<p>", "")
            .replace("</p>", "");
        if plain.contains('<') {
            return None;
        }
        let s = unescape_html(&plain).trim().to_owned();
        (!s.is_empty()).then_some(s)
    }
    /// 复用工作簿的稀疏连通区域选择，只有含语义起点的区域能够保留。
    pub fn regions(&self) -> Result<Vec<Value>> {
        let Some(area) = self.extent() else {
            return Ok(vec![]);
        };
        let mut starts = vec![];
        let mut spans = vec![];
        let mut points = vec![];
        for (r, row) in self.rows.iter().take(area.bottom + 1).enumerate() {
            for (c, &id) in row.iter().take(area.right + 1).enumerate() {
                let pt = (r as i64, c as i64);
                if id == COVER {
                    points.push(pt);
                    continue;
                }
                if let Some(cell) = self.cell(id) {
                    if !cell.html.trim().is_empty() {
                        starts.push(pt)
                    }
                    if cell.h > 1 || cell.w > 1 {
                        spans.push((pt.0, pt.1, cell.h as i64, cell.w as i64))
                    }
                    points.push(pt)
                }
            }
        }
        if starts.is_empty() {
            return Ok(vec![]);
        }
        let input = RegionInput {
            semantic_positions: starts.clone(),
            starts,
            content_points: points,
            content_rectangles: vec![],
            spans,
            max_row: area.bottom as i64,
            max_col: area.right as i64,
        };
        let selection = select_regions(input, None, true, false).map_err(malformed)?;
        let mut out = vec![];
        for idx in selection.kept_indices {
            let v = &selection.regions[idx];
            if let Some(b) = self.trim(Bounds {
                top: v.row_start as usize,
                bottom: v.row_end as usize,
                left: v.col_start as usize,
                right: v.col_end as usize,
            }) {
                out.push(if let Some(s) = self.singleton(b) {
                    json!({"type":"text","content":text_spans(&s,&[])})
                } else {
                    json!({"type":"table","content":self.render(b, v.col_end as usize)})
                })
            }
        }
        Ok(out)
    }
}
/// 仅解析图表明确声明的 A1 地址，不解释公式。超限或损坏的地址不能导致额外分配。
fn address(s: &str) -> Option<Bounds> {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\$?([A-Za-z]+)\$?([1-9][0-9]*)").unwrap());
    let mut hits = RE.captures_iter(s);
    let pos = |m: &regex::Captures<'_>| -> Option<(usize, usize)> {
        let row = m[2].parse::<usize>().ok()?;
        let mut col = 0;
        for c in m[1].bytes() {
            col = col * 26 + (c.to_ascii_uppercase() - b'A' + 1) as usize;
            if col > max_slots() {
                return None;
            }
        }
        (row <= max_slots()).then(|| (row - 1, col - 1))
    };
    let a = pos(&hits.next()?)?;
    let b = if let Some(m) = hits.last() {
        pos(&m)?
    } else {
        a
    };
    Some(Bounds {
        top: a.0.min(b.0),
        bottom: a.0.max(b.0),
        left: a.1.min(b.1),
        right: a.1.max(b.1),
    })
}
/// 取数值、分类、标题的声明范围并集。无法定位时只接收唯一非空数据表。
pub fn chart(
    p: &mut Parser<'_, '_, '_, '_>,
    root: Node<'_, '_>,
    preview: Option<&str>,
) -> Result<Option<Value>> {
    let Some(n) = root
        .descendants()
        .find(|e| e.has_tag_name((CHART, "chart")))
    else {
        return Ok(None);
    };
    let grids = root
        .descendants()
        .filter(|e| e.has_tag_name((TABLE, "table")))
        .map(|e| Grid::read(p, e))
        .collect::<Result<Vec<_>>>()?;
    let bounds = n
        .descendants()
        .flat_map(|c| {
            [
                (CHART, "values-cell-range-address"),
                (CHART, "label-cell-address"),
                (TABLE, "cell-range-address"),
            ]
            .into_iter()
            .filter_map(move |key| c.attribute(key).and_then(address))
        })
        .reduce(|a, b| Bounds {
            top: a.top.min(b.top),
            left: a.left.min(b.left),
            bottom: a.bottom.max(b.bottom),
            right: a.right.max(b.right),
        });
    let mut html = None;
    if let (Some(g), Some(area)) = (grids.first(), bounds)
        && let Some(full) = g.extent()
        && area.top <= full.bottom
        && area.left <= full.right
    {
        let clipped = Bounds {
            right: area.right.min(full.right),
            bottom: area.bottom.min(full.bottom),
            ..area
        };
        if let Some(trimmed) = g.trim(clipped) {
            html = Some(g.render(trimmed, clipped.right))
        }
    }
    if html.is_none() {
        let mut valid = grids.iter().filter_map(Grid::html);
        html = valid.next();
        if valid.next().is_some() {
            return Ok(None);
        }
    }
    let Some(content) = html else { return Ok(None) };
    let mut v = json!({"type":"chart","content":content});
    if let Some(s) = preview.filter(|s| !s.is_empty()) {
        v["image_base64"] = s.into()
    }
    Ok(Some(v))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    /// 裁剪只选合并起点时宽度仍含跨度，但原选区外的占位与其他行的实际值都不传入。
    fn crop_crosses_a_span() {
        let g = Grid {
            rows: vec![vec![1, COVER], vec![2, 3]],
            width: 2,
            cells: ["A", "B", "C"]
                .into_iter()
                .enumerate()
                .map(|(i, s)| Cell {
                    html: s.into(),
                    h: 1,
                    w: if i == 0 { 2 } else { 1 },
                })
                .collect(),
            ..Default::default()
        };
        let b = Bounds {
            top: 0,
            left: 0,
            bottom: 1,
            right: 0,
        };
        let area = g.trim(b).unwrap();
        assert_eq!(area.right, 1);
        assert_eq!(
            g.render(area, b.right),
            r#"<table><tbody><tr><td colspan="2">A</td><td></td></tr><tr><td>B</td><td></td></tr></tbody></table>"#
        );
        assert_eq!(
            g.html().unwrap(),
            r#"<table><tbody><tr><td colspan="2">A</td></tr><tr><td>B</td><td>C</td></tr></tbody></table>"#
        );
    }
}
