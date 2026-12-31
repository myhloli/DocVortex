//! XLS 和 XLSX 共用表格投影。发现、计费、实际内容去重、视觉块排序按相同阶段执行。
use super::{
    regions::{Merges, Regions},
    *,
};
use docvortex_common::content::spans::text_spans;
use docvortex_core::spreadsheet_regions::keep_maximal_by_semantic_sets;
use docvortex_formats::limit;
use docvortex_schema::{DocumentError, Result};
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write,
    sync::LazyLock,
};

pub(crate) const END: Position = (1_000_000_000, 1_000_000_000);
type Artifact = (Position, usize, Value);
#[derive(Default)]
pub(crate) struct Visuals {
    pub media: HashMap<Position, Vec<String>>,
    pub math: HashMap<Position, Vec<String>>,
    pub loose: Vec<Artifact>,
    pub pictures: Vec<(Position, String)>,
    pub charts: Vec<Chart>,
}
pub(crate) struct Chart {
    pub position: Position,
    pub order: usize,
    pub rows: Vec<(i64, i64)>,
    pub cols: Vec<(i64, i64)>,
    pub image: Option<String>,
}
impl Visuals {
    /// 原生公式按锚点归入表尾，来自预览图的公式保留与图像一致的媒体顺序。
    pub fn equation(&mut self, pos: Position, order: usize, latex: String, picture: bool) {
        if pos != END {
            if picture {
                self.media
                    .entry(pos)
                    .or_default()
                    .push(format!("<eq>{latex}</eq>"))
            } else {
                self.math.entry(pos).or_default().push(latex.clone())
            }
        }
        self.loose
            .push((pos, order, json!({"type":"equation","content":latex})));
    }
    /// 嵌入对象预览参与位置排序，其余游离图片追加到页尾。
    pub fn image(&mut self, pos: Position, order: Option<usize>, uri: String) {
        if pos != END {
            self.media
                .entry(pos)
                .or_default()
                .push(format!("<img src=\"{uri}\" />"))
        }
        if let Some(order) = order {
            self.loose
                .push((pos, order, json!({"type":"image","image_base64":uri})))
        } else {
            self.pictures.push((pos, uri))
        }
    }
}

/// 多个非空工作表才增加标题，空工作表仍然占一页。
pub(crate) fn finish(sheets: Vec<(String, Vec<Value>)>) -> Result<crate::RawPages> {
    let titles = sheets.iter().filter(|(_, p)| !p.is_empty()).count() > 1;
    crate::raw_pages(
        sheets
            .into_iter()
            .map(|(name, mut p)| {
                if titles && !p.is_empty() {
                    p.insert(
                        0,
                        json!({"type":"paragraph_title","level":2,"content":text_spans(&name,&[])}),
                    )
                }
                p
            })
            .collect(),
    )
}

/// 合并有序区间之后再累计轴长度，不提前展开不可信的引用。
fn axis(mut spans: Vec<(i64, i64)>) -> (usize, Vec<(i64, i64)>) {
    spans.sort_unstable();
    let mut out: Vec<(i64, i64)> = vec![];
    for (a, b) in spans {
        if a > b {
            continue;
        }
        if let Some(last) = out.last_mut()
            && a <= last.1 + 1
        {
            last.1 = last.1.max(b)
        } else {
            out.push((a, b))
        }
    }
    (out.iter().map(|(a, b)| (b - a + 1) as usize).sum(), out)
}

pub(crate) struct Projection {
    legacy: bool,
    slots: usize,
}
impl Projection {
    /// 全工作簿共享物化面积，旧格式沿用独立的限额和异常。
    pub fn new(legacy: bool) -> Self {
        Self { legacy, slots: 0 }
    }
    /// 在创建单元格、轴向量或 HTML 之前计费。
    fn charge(&mut self, slots: usize) -> Result<()> {
        let max = if self.legacy {
            limit(
                "xls.xls_converter.MAX_GRID_SLOTS",
                crate::ole::MAX_GRID_SLOTS,
            )
        } else {
            limit(
                "spreadsheet.projector.MAX_MATERIALIZED_GRID_SLOTS",
                1_000_000,
            )
        };
        if slots > max.saturating_sub(self.slots) {
            return Err(if self.legacy {
                crate::ole::over(format!("workbook extent exceeds max_grid_slots={max}"))
            } else {
                DocumentError::limit(
                    format!("Spreadsheet table exceeds max_materialized_grid_slots={max}"),
                    None,
                )
            });
        }
        self.slots += slots;
        Ok(())
    }
    /// 图表只使用选中行列的笛卡尔积，保留不连续选区内的合并关系。
    pub fn chart(
        &mut self,
        sheet: &Sheet,
        visuals: &Visuals,
        c: Chart,
    ) -> Result<Option<Artifact>> {
        let (nr, rows) = axis(c.rows);
        let (nc, cols) = axis(c.cols);
        let mut html = String::new();
        if nr > 0 && nc > 0 {
            self.charge(nr.saturating_mul(nc))?;
            let rows: Vec<_> = rows.into_iter().flat_map(|(a, b)| a..=b).collect();
            let cols: Vec<_> = cols.into_iter().flat_map(|(a, b)| a..=b).collect();
            let merges = Merges::selected(sheet, &rows, &cols);
            html = Table {
                sheet,
                visuals,
                merges: &merges,
                rows: &rows,
                cols: &cols,
            }
            .render(true)
            .0;
        } else if c.image.is_none() {
            return Ok(None);
        }
        let mut block = json!({"type":"chart","content":html});
        if let Some(image) = c.image {
            block["image_base64"] = Value::String(image)
        }
        Ok(Some((c.position, c.order, block)))
    }
    /// 先按实际可见单元格去重，再把未进入表格的媒体放回对应位置。
    pub fn page(&mut self, sheet: &Sheet, mut visuals: Visuals) -> Result<Vec<Value>> {
        let regions = Regions::discover(sheet, &visuals)?;
        let mut tables = vec![];
        let mut sets = vec![];
        for &r in &regions.ranges {
            self.charge(r.area())?;
            let rows: Vec<_> = (r.top..=r.bottom).collect();
            let cols: Vec<_> = (r.left..=r.right).collect();
            let (content, semantic, single) = Table {
                sheet,
                visuals: &visuals,
                merges: regions.lookup(r),
                rows: &rows,
                cols: &cols,
            }
            .render(false);
            sets.push(semantic);
            let block = if single {
                json!({"type":"text","content":text_spans(&content,&[])})
            } else {
                json!({"type":"table","content":content})
            };
            tables.push((r, block));
        }
        let mut used = HashSet::new();
        let mut artifacts = vec![];
        for (order, idx) in keep_maximal_by_semantic_sets(&sets).into_iter().enumerate() {
            let (r, block) = &mut tables[idx];
            used.extend(sets[idx].iter().copied());
            artifacts.push(((r.top, r.left), order, block.take()))
        }
        for c in std::mem::take(&mut visuals.charts) {
            if let Some(a) = self.chart(sheet, &visuals, c)? {
                artifacts.push(a)
            }
        }
        artifacts.extend(
            visuals
                .loose
                .into_iter()
                .filter(|(p, _, _)| !used.contains(p)),
        );
        artifacts.sort_by_key(|(p, i, _)| (*p, *i));
        let mut blocks: Vec<_> = artifacts.into_iter().map(|(_, _, b)| b).collect();
        for (p, uri) in visuals.pictures {
            if !used.contains(&p) {
                blocks.push(json!({"type":"image","image_base64":uri}))
            }
        }
        Ok(blocks)
    }
}

struct Table<'a> {
    sheet: &'a Sheet,
    visuals: &'a Visuals,
    merges: &'a Merges,
    rows: &'a [i64],
    cols: &'a [i64],
}
impl Table<'_> {
    /// 先处理单元格的富文本和可访问链接，普通文本保留原始换行。
    fn content(&self, p: Position) -> (String, bool) {
        let Some(c) = self.sheet.cells.get(&p) else {
            return (String::new(), false);
        };
        let Some(raw) = c.value.as_deref().filter(|v| !v.contains("DISPIMG")) else {
            return (String::new(), false);
        };
        if !raw.is_empty()
            && let Some(link) = c.link.as_deref().and_then(crate::rich::target)
        {
            let html = c.html.clone().unwrap_or_else(|| line_html(raw));
            return (
                format!("<a href=\"{}\">{html}</a>", escape_html(link, true)),
                true,
            );
        }
        c.html
            .as_ref()
            .map_or_else(|| (raw.to_owned(), false), |s| (s.clone(), true))
    }
    /// 边写 HTML 边记录语义坐标，不再复制完整矩形的中间单元格。
    fn render(&self, chart: bool) -> (String, Vec<Position>, bool) {
        static BLOCK: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?i)<\s*(p|ul|ol|li|div|table|blockquote|pre|h[1-6])\b").unwrap()
        });
        let mut out = String::from("<table>");
        let mut points = vec![];
        let mut singleton = None;
        let mut count = 0;
        let mut covered_until = vec![0; self.cols.len()];
        for (i, &row) in self.rows.iter().enumerate() {
            out.push_str("\n  <tr>");
            for (j, &col) in self.cols.iter().enumerate() {
                let p = (row, col);
                if covered_until[j] > i {
                    continue;
                }
                if self.merges.hidden.contains(&p) {
                    // 跨越选区边缘且锚点在区外的合并格需要一个空的占位单元。
                    out.push_str("\n    <td></td>");
                    continue;
                }
                let (h, w) = self.merges.spans.get(&p).copied().unwrap_or((1, 1));
                let h = h.min((self.rows.len() - i) as i64);
                let w = w.min((self.cols.len() - j) as i64);
                covered_until[j..j + w as usize].fill(i + h as usize);
                count += 1;
                let tag = if i == 0 { "th" } else { "td" };
                write!(out, "\n    <{tag}").unwrap();
                if h > 1 {
                    write!(out, " rowspan=\"{h}\"").unwrap()
                }
                if w > 1 {
                    write!(out, " colspan=\"{w}\"").unwrap()
                }
                out.push('>');
                let (s, rich) = self.content(p);
                let images = self.visuals.media.get(&p);
                let math = self.visuals.math.get(&p);
                if !chart && (!s.trim().is_empty() || images.is_some() || math.is_some()) {
                    points.push(p)
                }
                if count == 1
                    && !rich
                    && h == 1
                    && w == 1
                    && !chart
                    && images.is_none()
                    && math.is_none()
                {
                    singleton = Some(s.clone())
                }
                let mut body = if rich { s } else { escape_html(&s, true) };
                if let Some(values) = images {
                    for media in values {
                        if !body.is_empty() {
                            body.push_str("<br>")
                        }
                        body.push_str(media)
                    }
                }
                if let Some(values) = math {
                    for formula in values {
                        write!(body, "<eq>{formula}</eq>").unwrap()
                    }
                }
                if rich && BLOCK.is_match(&body) {
                    out.push_str(&body)
                } else {
                    write!(out, "<p>{body}</p>").unwrap()
                }
                write!(out, "</{tag}>").unwrap();
            }
            out.push_str("\n  </tr>")
        }
        if count == 1
            && let Some(value) = singleton
        {
            return (value, points, true);
        }
        out.push_str("\n</table>");
        (out, points, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证长合并不会凭空写出尾部，短合并的公共边界保留。
    #[test]
    fn trimmed_edges() {
        for end in [3, 800] {
            let mut sheet = Sheet::default();
            sheet.cells.insert((0, 0), Cell::plain("A"));
            sheet.cells.insert((1, 0), Cell::plain("B"));
            sheet.cells.insert((1, 2), Cell::plain("C"));
            sheet.merges.push(Range {
                top: 0,
                left: 0,
                bottom: 0,
                right: end,
            });
            let mut proj = Projection::new(false);
            let blocks = proj.page(&sheet, Visuals::default()).unwrap();
            assert_eq!(blocks.len(), 1);
            assert!(
                blocks[0]["content"]
                    .as_str()
                    .unwrap()
                    .contains("colspan=\"3\"")
            );
            assert_eq!(proj.slots, 6);
        }
    }
    /// 不连续选区的空格、图片、公式和安全链接按照可见顺序保留。
    #[test]
    fn chart_data() {
        let mut sheet = Sheet::default();
        sheet.cells.insert(
            (2, 4),
            Cell {
                link: Some("a?x=1&y=2".into()),
                ..Cell::plain("a&b")
            },
        );
        let mut v = Visuals::default();
        v.image((2, 4), None, "img".into());
        v.equation((2, 4), 0, "x".into(), false);
        let chart = Chart {
            position: (0, 0),
            order: 10000,
            rows: vec![(0, 0), (2, 2)],
            cols: vec![(4, 4)],
            image: None,
        };
        let mut p = Projection::new(false);
        let (_, _, block) = p.chart(&sheet, &v, chart).unwrap().unwrap();
        assert_eq!(p.slots, 2);
        assert_eq!(
            block["content"],
            "<table>\n  <tr>\n    <th><p></p></th>\n  </tr>\n  <tr>\n    <td><p><a href=\"a?x=1&amp;y=2\">a&amp;b</a><br><img src=\"img\" /><eq>x</eq></p></td>\n  </tr>\n</table>"
        );
    }
    /// 大包围框只向胜出的候选计费，失败时不改变剩余预算。
    #[test]
    fn budget() {
        let mut s = Sheet::default();
        for i in 0..1001 {
            s.cells.insert((i, 0), Cell::plain("a"));
            s.cells.insert((0, i), Cell::plain("a"));
        }
        s.cells.insert((0, 0), Cell::plain("DISPIMG(\"missing\")"));
        let mut p = Projection::new(false);
        assert!(
            p.page(&s, Visuals::default())
                .unwrap_err()
                .message
                .contains("max_materialized_grid_slots=1000000")
        );
        assert_eq!(p.slots, 0);
        s.cells.clear();
        for i in 0..410 {
            for j in 0..4 {
                s.cells.insert((2 * i, 3 * i + j), Cell::plain("b"));
            }
        }
        assert_eq!(p.page(&s, Visuals::default()).unwrap().len(), 410);
        assert_eq!(p.slots, 1640)
    }
}
