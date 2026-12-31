//! 结构表先在完整逻辑网格验证跨度，再投影到当前页。黑色闭合边框只用于修正视觉范围。
use super::*;
use docvortex_pdf::Orientation::{Horizontal, Vertical};

/// 无法直接按行引用提取表身时，按字符基线去掉首行，至少保留两个数据行。
fn physical(members: &[&Object]) -> Option<Box4> {
    let mut glyphs = members
        .iter()
        .flat_map(|o| &o.chars)
        .filter(|c| visible(c))
        .filter_map(|c| Some((c.origin?[1], c.tight_bbox.flatten()?)))
        .collect::<Vec<_>>();
    glyphs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut y = f64::NEG_INFINITY;
    let mut count = 0;
    let mut boxes = vec![];
    for (baseline, b) in glyphs {
        if baseline - y > 0.35 * (b[3] - b[1]) {
            y = baseline;
            count += 1
        }
        if count > 1 {
            boxes.push(b)
        }
    }
    if count < 3 {
        return None;
    }
    boxes.into_iter().reduce(geo::union_pair)
}
/// 验证外框每条边都由黑色实心矩形连续覆盖，不能把装饰线或邻近正文当表边。
fn closed(
    v: &PdfPageVectorGeometry,
    old: Box4,
    body: Box4,
    external: impl Iterator<Item = Box4>,
) -> Option<Box4> {
    let h = v
        .drawing_lines
        .iter()
        .filter(|r| r.orientation == Horizontal && r.bbox[0] <= body[0] && r.bbox[2] >= body[2])
        .map(|r| r.bbox)
        .collect::<Vec<_>>();
    let vert = v
        .drawing_lines
        .iter()
        .filter(|r| r.orientation == Vertical && r.bbox[1] <= body[1] && r.bbox[3] >= body[3])
        .map(|r| r.bbox)
        .collect::<Vec<_>>();
    let t = h
        .iter()
        .rev()
        .filter(|r| r[3] <= body[1] + 1.)
        .max_by(|a, b| a[3].total_cmp(&b[3]))?;
    let d = h
        .iter()
        .filter(|r| r[1] >= body[3] - 1.)
        .min_by(|a, b| a[1].total_cmp(&b[1]))?;
    let l = vert
        .iter()
        .rev()
        .filter(|r| r[2] <= body[0] + 1.)
        .max_by(|a, b| a[2].total_cmp(&b[2]))?;
    let r = vert
        .iter()
        .filter(|r| r[0] >= body[2] - 1.)
        .min_by(|a, b| a[0].total_cmp(&b[0]))?;
    if ![t, d]
        .iter()
        .all(|a| (a[0] - l[2]).abs() <= 1. && (a[2] - r[0]).abs() <= 1.)
        || ![l, r]
            .iter()
            .all(|a| (a[1] - t[3]).abs() <= 1. && (a[3] - d[1]).abs() <= 1.)
        || !vert.iter().any(|a| {
            l[2] < a[0] && a[0] < r[0] && (a[1] - l[1]).abs() <= 1. && (a[3] - l[3]).abs() <= 1.
        })
        || !h.iter().any(|a| {
            t[3] < a[1] && a[1] < d[1] && (a[0] - t[0]).abs() <= 1. && (a[2] - t[2]).abs() <= 1.
        })
    {
        return None;
    }
    let black = v
        .path_infos
        .iter()
        .filter(|p| p.fill_visible && p.fill_rgba == Some([0, 0, 0, 255]))
        .flat_map(|p| &p.rectangle_bboxes)
        .collect::<Vec<_>>();
    for (edge, k) in [(t, 0), (d, 0), (l, 1), (r, 1)] {
        let a = 1 - k;
        let mut ranges = black
            .iter()
            .filter(|b| edge[a + 2].min(b[a + 2]) > edge[a].max(b[a]))
            .map(|b| (b[k], b[k + 2]))
            .collect::<Vec<_>>();
        ranges.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut covered = edge[k];
        for (start, end) in ranges {
            if start > covered + 0.15 {
                break;
            }
            covered = covered.max(end)
        }
        if covered < edge[k + 2] - 0.15 {
            return None;
        }
    }
    let frame = [*t, *d, *l, *r].into_iter().fold(old, geo::union_pair);
    (!external
        .into_iter()
        .any(|b| geo::overlap(b, frame, false) > 0.))
    .then_some(frame)
}
/// 结构表允许显式行组，行列跨度必须是正整数，限制完整展开后的槽位数。
fn topology<'a>(rows: &[&'a Node], id: &str) -> R<Vec<Slot<'a>>> {
    let mut occupied = HashSet::new();
    let mut cells = vec![];
    let mut columns = 0;
    for (i, row) in rows.iter().enumerate() {
        let mut j = 0;
        for c in row
            .nodes()
            .filter(|c| matches!(c.role.as_str(), "TH" | "TD"))
        {
            while occupied.contains(&(i, j)) {
                j += 1
            }
            let span = |key: &str| {
                c.attributes
                    .get("Table")
                    .and_then(|v| v.get(key))
                    .map_or(1, |n| n.as_u64().unwrap_or_default() as usize)
            };
            let (h, w) = (span("RowSpan"), span("ColSpan"));
            if !(1..=rows.len() - i).contains(&h) || !(1..=1024).contains(&w) {
                return Err(format!("Invalid table span in {}", c.identity));
            }
            if occupied.len() + h * w > 100000
                || (i..i + h).any(|r| (j..j + w).any(|col| !occupied.insert((r, col))))
            {
                return Err(format!("Conflicting table cells in {}", c.identity));
            }
            cells.push(Slot { i, j, h, w, c });
            j += w;
            columns = columns.max(j)
        }
    }
    if columns == 0 || occupied.len() != rows.len() * columns {
        return Err(format!("Incomplete table grid in {id}"));
    }
    Ok(cells)
}
struct Slot<'a> {
    i: usize,
    j: usize,
    h: usize,
    w: usize,
    c: &'a Node,
}

impl Assembler<'_> {
    /// 需要确认物理表框或脚注时才打开页面，一次读取的路径仅保留到当前页结束。
    pub(super) fn geometry(&self) -> R<&PdfPageVectorGeometry> {
        if let Some(v) = self.vectors.get() {
            return Ok(v);
        }
        let page = self
            .document
            .page(self.page.page_index)
            .map_err(|e| e.to_string())?;
        let v = page.get_vector_geometry().map_err(|e| e.to_string())?;
        let _ = self.vectors.set(v);
        Ok(self.vectors.get().unwrap())
    }
    /// 只输出当前页有内容的逻辑行，跨页单元的跨度按可见行数重算。
    pub(super) fn table(&mut self, n: &Node, m: &[&Object]) -> R<Value> {
        let mut rows = vec![];
        for v in n.nodes() {
            match v.role.as_str() {
                "TR" => rows.push(v),
                "THead" | "TBody" | "TFoot" => rows.extend(v.nodes().filter(|c| c.role == "TR")),
                _ => {}
            }
        }
        let slots = topology(&rows, &n.identity)?;
        let mut selected = Vec::new();
        let mut boxes = vec![];
        for (i, row) in rows.iter().enumerate() {
            let members = self.objects(row)?;
            if members.is_empty() {
                continue;
            }
            if !selected.is_empty() {
                boxes.extend(members.into_iter().filter(|o| !o.chars.is_empty()))
            }
            selected.push(i)
        }
        let mut projected = selected
            .iter()
            .map(|&i| (i, vec![]))
            .collect::<BTreeMap<_, Vec<(usize, String)>>>();
        let mut glyphs = vec![];
        for Slot { i, j, h, w, c } in slots {
            let a = selected.partition_point(|&v| v < i);
            let end = selected.partition_point(|&v| v < i + h);
            if a == end {
                continue;
            }
            let content = html(&fold(&self.spans(c)?)?);
            let scope = match (
                c.role.as_str(),
                c.attributes.get("Table").and_then(|v| v["Scope"].as_str()),
            ) {
                ("TH", Some("/Column")) => " scope=\"col\"",
                ("TH", Some("/Row")) => " scope=\"row\"",
                _ => "",
            };
            let tag = c.role.to_ascii_lowercase();
            let value = format!(
                "<{tag} rowspan=\"{}\" colspan=\"{w}\"{scope}>{content}</{tag}>",
                end - a
            );
            projected.get_mut(&selected[a]).unwrap().push((j, value));
            if self.layout {
                glyphs.extend(
                    self.objects(c)?
                        .iter()
                        .flat_map(|v| &v.chars)
                        .filter_map(glyph),
                )
            }
        }
        if projected.is_empty() {
            return Err(format!("No table rows for {}", n.identity));
        }
        let mut s = String::from("<table>");
        for mut row in projected.into_values() {
            row.sort();
            s.push_str("<tr>");
            for (_, cell) in row {
                s.push_str(&cell)
            }
            s.push_str("</tr>")
        }
        s.push_str("</table>");
        let mut block = self.block(n, "table", s.into(), None, m)?;
        let body = if selected.len() >= 3 {
            bounds(&boxes)
        } else {
            physical(m)
        };
        if let Some(body) = body
            && let Some(b) = bbox(&block["bbox"])
        {
            let ids = m.iter().map(|v| v.index).collect::<HashSet<_>>();
            let remaining = self
                .page
                .objects
                .iter()
                .filter(|v| !ids.contains(&v.index) && v.chars.iter().any(visible))
                .filter_map(|v| v.bbox);
            let size = self.page.size;
            let old = std::array::from_fn(|i| b[i] * size[i % 2]);
            if let Some(frame) = closed(self.geometry()?, old, body, remaining)
                && frame != old
            {
                block["bbox"] = json!(normalized(frame, size))
            }
        }
        if self.layout {
            retain(&mut block, glyphs.into_iter())
        }
        Ok(block)
    }
}
