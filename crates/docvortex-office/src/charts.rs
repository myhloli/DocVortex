//! OOXML 图表按工作簿、内置缓存、首张非空工作表的优先顺序还原为表格。
use super::*;
use crate::{
    opc::{self, Element},
    spreadsheet::{Book, date_serial},
};
use docvortex_common::assets::{escape_html, xml_text};
use roxmltree::Node;
use std::fmt::Write;

const NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/chart";
const MAX_CACHE: usize = 100_000;
#[derive(PartialEq, Eq, Clone, Copy)]
enum Kind {
    Category,
    Scatter,
    Bubble,
}
/// 按图表类型区分类别、散点和气泡轴，只有同类图可合并展示。
fn plot(tag: &str) -> Option<Kind> {
    match tag {
        "bubbleChart" => Some(Kind::Bubble),
        "scatterChart" => Some(Kind::Scatter),
        "areaChart" | "area3DChart" | "barChart" | "bar3DChart" | "doughnutChart" | "lineChart"
        | "line3DChart" | "ofPieChart" | "pieChart" | "pie3DChart" | "radarChart"
        | "stockChart" | "surfaceChart" | "surface3DChart" => Some(Kind::Category),
        _ => None,
    }
}
/// 图表标题由各段绘图文本按文档顺序拼接。
fn title(node: Node<'_, '_>) -> String {
    node.child("title")
        .into_iter()
        .flat_map(|p| p.descendants())
        .filter(|p| p.has_tag_name((opc::DRAW, "t")))
        .filter_map(|n| n.text())
        .collect::<String>()
        .trim()
        .to_owned()
}
/// 保留稀疏缓存缺值，最后出现的同序号点优先。先检查跨度再分配空间。
fn points(cache: Node<'_, '_>, date: Option<bool>) -> Option<Vec<String>> {
    let mut items = vec![];
    for n in cache.children().filter(|v| v.name() == "pt") {
        let Some(i) = n.number::<usize>("idx") else {
            continue;
        };
        if i >= MAX_CACHE {
            return None;
        }
        let s = n.child("v").and_then(|n| n.text()).unwrap_or_default();
        let value = date
            .and_then(|mac| date_serial(s.trim().parse().ok()?, mac, true, false))
            .unwrap_or_else(|| s.to_owned());
        if i >= items.len() {
            items.resize_with(i + 1, String::new)
        }
        items[i] = value;
    }
    Some(items)
}
/// 多级分类按同一索引合并各层非空项，不向后填充空标签。
fn cache(node: Node<'_, '_>, date: Option<bool>) -> Option<Vec<String>> {
    if node.name() == "multiLvlStrRef" {
        let mut labels = Vec::<String>::new();
        for level in node
            .child("multiLvlStrCache")?
            .children()
            .filter(|n| n.name() == "lvl")
        {
            let entries = points(level, None)?;
            labels.resize_with(entries.len().max(labels.len()), String::new);
            for (value, s) in labels.iter_mut().zip(entries) {
                if s.is_empty() {
                    continue;
                }
                if !value.is_empty() {
                    value.push_str(" / ")
                }
                value.push_str(&s)
            }
        }
        Some(labels)
    } else {
        points(
            node.child("strCache").or_else(|| node.child("numCache"))?,
            date,
        )
    }
}
/// 查找序列的缓存和公式引用。图表自带的文字标签属于独立来源。
fn reference<'a, 'i>(node: Node<'a, 'i>, key: &str) -> Option<Node<'a, 'i>> {
    let c = node.child(key)?;
    ["strRef", "numRef", "multiLvlStrRef"]
        .iter()
        .find_map(|k| c.child(k))
}
/// 在具体来源读取一列，不将两个来源拼成一组坐标。
fn vector(n: Node<'_, '_>, book: Option<&Book>, date: Option<bool>) -> Option<Vec<String>> {
    if let Some(w) = book {
        return w.vector(n.child("f")?.text()?.trim(), date);
    }
    cache(n, date)
}
/// 优先读取名称单元格。其次使用缓存标题或字面值，均为空时按系列编号。
fn series_name(n: Node<'_, '_>, i: usize, book: Option<&Book>) -> String {
    let label = n.child("tx").and_then(|t| {
        if let Some(s) = t.child("strRef") {
            if let Some(w) = book
                && let Some(first) = vector(s, Some(w), None)
                    .and_then(|v| v.into_iter().next())
                    .filter(|s| !s.is_empty())
            {
                return Some(first);
            }
            if let Some(raw) = s.child("strCache") {
                return points(raw, None)?.into_iter().next();
            }
        }
        t.child("v")?.text().map(|s| s.trim().to_owned())
    });
    label
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Series{}", i + 1))
}
/// 严格跟随工作簿中的关系和原始列顺序，只有所有序列都能读取时才选用该来源。
struct Spec<'a, 'i> {
    kind: Kind,
    series: Vec<Node<'a, 'i>>,
    axis: String,
    date: Option<bool>,
    tag: &'a str,
}
impl<'a, 'i: 'a> Spec<'a, 'i> {
    /// 解析单一图或同类组合，坐标轴上的标题不与总标题混用。
    fn parse(root: Node<'a, 'i>) -> Option<Self> {
        let area = root
            .descendants()
            .find(|n| n.has_tag_name((NS, "plotArea")))?;
        let mut plots = area
            .children()
            .filter_map(|n| plot(n.name()).map(|kind| (kind, n)));
        let (kind, first) = plots.next()?;
        let mut tag = first.name();
        let mut series = first
            .children()
            .filter(|n| n.name() == "ser")
            .collect::<Vec<_>>();
        for (t, p) in plots {
            if kind != t {
                return None;
            }
            tag = "comboChart";
            series.extend(p.children().filter(|n| n.name() == "ser"));
        }
        let date = area
            .child("dateAx")
            .map(|_| root.value("date1904") == Some("1"));
        let category = area
            .child("dateAx")
            .or_else(|| area.child("catAx"))
            .map(title)
            .unwrap_or_default();
        let axis = if kind == Kind::Category {
            category
        } else {
            area.children()
                .filter(|n| n.name() == "valAx" && n.value("axPos") == Some("b"))
                .map(title)
                .find(|s| !s.is_empty())
                .unwrap_or(category)
        };
        Some(Self {
            kind,
            series,
            axis,
            date,
            tag,
        })
    }
    /// 分类图只使用首个可用的分类轴，数值每系列独立一列。
    fn category(&self, book: Option<&Book>) -> Option<String> {
        let mut categories = vec![];
        for &s in &self.series {
            let Some(r) = reference(s, "cat") else {
                continue;
            };
            if book.is_some()
                && r.child("f")
                    .and_then(|n| n.text())
                    .is_none_or(|s| s.trim().is_empty())
            {
                continue;
            }
            categories = if book.is_some() {
                vector(r, book, self.date)?
            } else {
                cache(r, self.date).unwrap_or_default()
            };
            if book.is_some() || !categories.is_empty() {
                break;
            }
        }
        let mut columns = vec![(self.axis.clone(), categories)];
        for (i, &s) in self.series.iter().enumerate() {
            let key = if book.is_none() && s.child("val").is_none() {
                "yVal"
            } else {
                "val"
            };
            let vals = reference(s, key).and_then(|r| vector(r, book, None));
            let values = if book.is_some() {
                vals?
            } else {
                vals.unwrap_or_default()
            };
            columns.push((series_name(s, i, book), values))
        }
        table(&columns)
    }
    /// 散点和气泡图按 X 序列是否完全一致决定共享列或每个系列单独输出。
    fn coordinates(&self, book: Option<&Book>) -> Option<String> {
        let mut series = vec![];
        for (i, &s) in self.series.iter().enumerate() {
            let one = |key: &str| {
                vector(reference(s, key)?, book, None).filter(|v| book.is_some() || !v.is_empty())
            };
            let x = one("xVal")?;
            let y = one(if book.is_none() && s.child("val").is_some() {
                "val"
            } else {
                "yVal"
            })?;
            let size = if self.kind == Kind::Bubble {
                Some(one("bubbleSize")?)
            } else {
                None
            };
            series.push((series_name(s, i, book), x, y, size));
        }
        let shared = series.windows(2).all(|p| p[0].1 == p[1].1);
        let mut columns = vec![];
        for (name, x, y, size) in series {
            if shared {
                if columns.is_empty() {
                    columns.push((self.axis.clone(), x))
                }
                columns.push((name.clone(), y))
            } else {
                columns.push((format!("{name} X"), x));
                columns.push((format!("{name} Y"), y))
            }
            if let Some(size) = size {
                columns.push((format!("{name} size"), size))
            }
        }
        table(&columns)
    }
    /// 空系列和缺失数值应由下一级回退处理。
    fn render(&self, book: Option<&Book>) -> Option<String> {
        if self.series.is_empty() {
            return None;
        }
        if self.kind == Kind::Category {
            self.category(book)
        } else {
            self.coordinates(book)
        }
    }
}
/// 分离表头和数据行，缺值显示为空格位。
fn render<'a>(
    headers: impl Iterator<Item = &'a str>,
    rows: usize,
    width: usize,
    cell: impl Fn(usize, usize) -> &'a str,
) -> String {
    let mut out = String::from("<table><thead><tr>");
    for name in headers {
        write!(out, "<th>{}</th>", escape_html(name, true)).unwrap()
    }
    out.push_str("</tr></thead><tbody>");
    for r in 0..rows {
        out.push_str("<tr>");
        for c in 0..width {
            write!(out, "<td>{}</td>", escape_html(cell(r, c), true)).unwrap()
        }
        out.push_str("</tr>")
    }
    out.push_str("</tbody></table>");
    out
}
/// 按最长列决定行数，先约束最终输出的网格大小。
fn table(columns: &[(String, Vec<String>)]) -> Option<String> {
    let count = columns.iter().map(|p| p.1.len()).max()?;
    if count == 0 || count.saturating_mul(columns.len()) > crate::ole::MAX_GRID_SLOTS {
        return None;
    }
    Some(render(
        columns.iter().map(|p| p.0.as_str()),
        count,
        columns.len(),
        |r, c| columns[c].1.get(r).map_or("", String::as_str),
    ))
}
/// 使用实际有内容的首尾行，保留前置空白列、内部空缺和表头。
fn fallback(book: &Book) -> Result<String> {
    for sheet in &book.sheets {
        let values = sheet
            .cells
            .iter()
            .filter_map(|(p, c)| {
                let s = c.chart_value(None);
                (!s.is_empty()).then_some((*p, s))
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        let Some((&(top, _), _)) = values.first_key_value() else {
            continue;
        };
        let bottom = values.last_key_value().unwrap().0.0;
        let width = values.keys().map(|p| p.1).max().unwrap() as usize + 1;
        let height = (bottom - top) as usize;
        if width.saturating_mul(height + 1) > crate::ole::MAX_GRID_SLOTS {
            return Err(DocumentError::limit(
                "Embedded workbook exceeds its grid budget",
                None,
            ));
        }
        let get = |r: usize, c: usize| {
            values
                .get(&(top + r as i64, c as i64))
                .map_or("", String::as_str)
        };
        return Ok(render(
            (0..width).map(|c| get(0, c)),
            height,
            width,
            |r, c| get(r + 1, c),
        ));
    }
    Ok(String::new())
}
/// 损坏工作簿可以使用可靠缓存；资源错误始终向上传播。
fn read(data: &[u8]) -> Result<Option<Book>> {
    if data.is_empty() {
        return Ok(None);
    }
    match Package::open(data).and_then(|pkg| {
        pkg.validate_ooxml()?;
        crate::xlsx::book::load(&pkg, true)
    }) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.code == "resource_limit" => Err(e),
        Err(_) => Ok(None),
    }
}
/// 仅展开独立的嵌入工作簿。
pub fn workbook_table(data: &[u8]) -> Result<String> {
    match read(data)? {
        Some(book) => fallback(&book),
        None => Ok(String::new()),
    }
}
/// 返回解析后的图表种类，组合图统一命名。
pub fn chart_type(data: &[u8]) -> Option<String> {
    let source = xml_text(data).ok()?;
    let doc = opc::parse(&source).ok()?;
    Some(Spec::parse(doc.root_element())?.tag.to_owned())
}
/// 完整图表提取链，主来源不可用时依次尝试缓存与普通工作表。
pub fn chart_html(data: &[u8], workbook: &[u8]) -> Result<String> {
    let book = read(workbook)?;
    if let Ok(source) = xml_text(data)
        && let Ok(doc) = opc::parse(&source)
        && let Some(spec) = Spec::parse(doc.root_element())
    {
        if let Some(w) = &book
            && let Some(html) = spec.render(Some(w))
        {
            return Ok(html);
        }
        if let Some(html) = spec.render(None) {
            return Ok(html);
        }
    }
    if let Some(w) = book {
        fallback(&w)
    } else {
        Ok(String::new())
    }
}
