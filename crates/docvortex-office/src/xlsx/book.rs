//! OOXML 工作簿读取。共享字符串、日期样式及合并范围按表解析，只持有实际存在的单元格。
use crate::{
    opc::{self, Element, MAX_PART, Relation},
    spreadsheet::{self as ss, Book, Cell, Sheet},
    *,
};
use docvortex_formats::limit;
use regex::Regex;
use roxmltree::Node;
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

/// 将没有可用根或过深的 XML 统一报告为当前 ZIP 部件错误。
fn xml_failure(name: &str) -> DocumentError {
    failed(format!("Invalid XLSX XML part: {name}"))
}
/// 检查控制部件与实际工作表的 XML 结构，不展开实体或访问外部文档。
fn xml<'a>(text: &'a str, name: &str) -> Result<roxmltree::Document<'a>> {
    let doc = roxmltree::Document::parse_with_options(
        text,
        roxmltree::ParsingOptions {
            nodes_limit: 16_000_000,
            ..Default::default()
        },
    )
    .map_err(|e| match e {
        roxmltree::Error::DtdDetected => {
            failed(format!("XLSX XML part must not contain a DTD: {name}"))
        }
        _ => xml_failure(name),
    })?;
    let mut stack = vec![doc.root().children()];
    while let Some(children) = stack.last_mut() {
        match children.next() {
            None => {
                stack.pop();
            }
            Some(n) if n.is_element() => {
                if stack.len() > 256 {
                    return Err(xml_failure(name));
                }
                if n.has_children() {
                    stack.push(n.children())
                }
            }
            _ => (),
        }
    }
    Ok(doc)
}
/// 按内容类型优先级识别主工作簿，非标准目录可由根关系回退。
fn main(pkg: &Package<'_>) -> Result<String> {
    if pkg.contains(opc::TYPES) {
        let text = pkg.xml(opc::TYPES, MAX_PART)?;
        let doc = xml(&text, opc::TYPES)?;
        let mut fallback = false;
        for suffix in [
            "ms-excel.template.macroEnabled.main+xml",
            "openxmlformats-officedocument.spreadsheetml.template.main+xml",
            "ms-excel.sheet.macroEnabled.main+xml",
            "openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
        ] {
            let mime = format!("application/vnd.{suffix}");
            for part in doc
                .root_element()
                .children()
                .filter(|n| n.attr("ContentType") == Some(mime.as_str()))
            {
                if part.name() == "Override" {
                    return Ok(part.attr_s("PartName").trim_start_matches('/').to_owned());
                }
                fallback |= part.name() == "Default";
            }
        }
        if fallback {
            return Ok("xl/workbook.xml".into());
        }
    }
    opc::main_part(pkg, FileSuffix::Xlsx)
}

#[derive(Default)]
struct MergeBudget {
    ranges: usize,
    cells: usize,
}
impl MergeBudget {
    /// 按原始记录计费，不因范围重叠、隐藏表或重复表引用而减少。
    fn validate(&mut self, sheet: &mut Sheet, root: Node<'_, '_>) -> Result<()> {
        let max_ranges = limit("xlsx.resource_budget.MAX_MERGE_RANGES", 100000);
        let max_cells = limit("xlsx.resource_budget.MAX_MERGED_CELLS", 500000);
        let single = limit("xlsx.resource_budget.MAX_MERGE_RANGE_CELLS", 100000);
        for elem in root.descendants().filter(|e| {
            e.name() == "mergeCell" && e.parent().is_some_and(|p| p.name() == "mergeCells")
        }) {
            self.ranges += 1;
            if self.ranges > max_ranges {
                return Err(DocumentError::limit(
                    format!("XLSX exceeds max_merge_ranges={max_ranges}"),
                    None,
                ));
            }
            let s = elem.attr_s("ref");
            let bounds = ss::range(s).ok_or_else(|| {
                failed(format!("Invalid XLSX merged range in {}: {s}", sheet.part))
            })?;
            let area = bounds.area();
            if area > single {
                return Err(DocumentError::limit(
                    format!("XLSX merged range exceeds max_merge_range_cells={single}"),
                    None,
                ));
            }
            self.cells += area;
            if self.cells > max_cells {
                return Err(DocumentError::limit(
                    format!("XLSX exceeds max_merged_cells={max_cells}"),
                    None,
                ));
            }
            sheet.merges.push(bounds)
        }
        Ok(())
    }
}
/// 读取普通或富文本单元格，忽略拼音标记和扩展属性，保留内联字体的层次。
fn rich_text(node: Node<'_, '_>, shared: bool) -> Cell {
    let mut raw = String::new();
    let mut html = String::new();
    let mut rich = false;
    for child in node.children().filter(|n| matches!(n.name(), "t" | "r")) {
        let value = if child.name() == "r" {
            child.child("t").and_then(|v| v.text())
        } else {
            child.text()
        }
        .unwrap_or_default();
        let value = if shared {
            value.replace("x005F_", "")
        } else {
            value.to_owned()
        };
        raw.push_str(&value);
        let mut h = ss::line_html(&value);
        if !h.is_empty()
            && let Some(font) = child.child("rPr")
        {
            rich = true;
            let active = |key: &str| {
                font.child(key)
                    .is_some_and(|p| !matches!(p.val(), Some("0" | "false" | "off" | "none")))
            };
            let va = font.value("vertAlign");
            h = ss::Font {
                bold: active("b"),
                italic: active("i"),
                strike: active("strike"),
                underline: active("u"),
                sup: va == Some("superscript"),
                sub: va == Some("subscript"),
            }
            .wrap(h);
        }
        html.push_str(&h)
    }
    Cell {
        html: rich.then_some(html),
        ..Cell::plain(raw)
    }
}
/// 工作表中只保留影响实际提取值的日期与持续时间类型。
fn date_styles(root: Node<'_, '_>) -> Vec<(bool, bool)> {
    static STRIP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#""[^"]*"|\\.|[^\\]\[[^\]]*\]"#).unwrap());
    static ELAPSED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\[(?:hh?|mm?|ss?)\]").unwrap());
    let mut custom = HashMap::new();
    for p in root.descendants().filter(|n| n.name() == "numFmt") {
        let Some(key) = p.number::<i64>("numFmtId") else {
            continue;
        };
        let code = p.attr_s("formatCode").split(';').next().unwrap_or_default();
        let elapsed = ELAPSED.is_match(code);
        let date = elapsed
            || STRIP
                .replace_all(code, "")
                .bytes()
                .any(|c| b"ymdhs".contains(&c.to_ascii_lowercase()));
        custom.insert(key, (date, elapsed));
    }
    root.child("cellXfs")
        .into_iter()
        .flat_map(|v| v.children())
        .filter(|v| v.name() == "xf")
        .map(|n| {
            let id = n.number::<i64>("numFmtId").unwrap_or(0);
            custom
                .get(&id)
                .copied()
                .unwrap_or((matches!(id,14..=22|45..=47), id == 46))
        })
        .collect()
}
struct Strings {
    shared: Vec<Cell>,
    dates: Vec<(bool, bool)>,
    mac: bool,
}
impl Strings {
    /// 共享字符串与样式表使用工作簿关系指向的部件。
    fn load(pkg: &Package<'_>, rels: &[Relation], mac: bool, embedded: bool) -> Result<Self> {
        let mut s = Self {
            shared: vec![],
            dates: vec![],
            mac,
        };
        for (kind, name) in [
            ("sharedStrings", "xl/sharedStrings.xml"),
            ("styles", "xl/styles.xml"),
        ] {
            let path = rels
                .iter()
                .find(|r| r.kind == kind && !r.external)
                .map_or(name, |v| &v.target);
            if !pkg.contains(path) {
                continue;
            }
            let source = pkg.xml(path, MAX_PART)?;
            let doc = xml(&source, path)?;
            if kind == "styles" {
                // 嵌入工作簿的只读分支不重写损坏的样式。正文解析器则能忽略无效外观。
                if embedded
                    && doc.descendants().any(|p| match p.name() {
                        "fill" if p.parent().is_some_and(|n| n.name() == "fills") => {
                            !p.children().any(|v| v.is_element())
                        }
                        "family" => p
                            .number::<f64>("val")
                            .is_some_and(|v| !(0.0..=14.0).contains(&v)),
                        "color" | "fgColor" | "bgColor" => p
                            .number::<f64>("tint")
                            .is_some_and(|v| !(-1.0..=1.0).contains(&v)),
                        _ => false,
                    })
                {
                    return Err(invalid("Invalid embedded workbook stylesheet"));
                }
                s.dates = date_styles(doc.root_element())
            } else {
                s.shared = doc
                    .root_element()
                    .children()
                    .filter(|n| n.name() == "si")
                    .map(|n| rich_text(n, true))
                    .collect()
            }
        }
        Ok(s)
    }
    /// 读取公式的缓存值。没有缓存时留空，不计算外部链接或宏表达式。
    fn cell(&self, n: Node<'_, '_>) -> Result<Cell> {
        let t = n.attr_s("t");
        if t == "inlineStr" {
            return Ok(n
                .child("is")
                .map(|e| rich_text(e, false))
                .unwrap_or_default());
        }
        let Some(v) = n
            .child("v")
            .and_then(|x| x.text())
            .filter(|s| !s.is_empty())
        else {
            return Ok(Cell::default());
        };
        Ok(match t {
            "s" => v
                .parse::<usize>()
                .ok()
                .and_then(|i| self.shared.get(i))
                .cloned()
                .unwrap_or_default(),
            "b" => Cell::plain(if v == "0" { "False" } else { "True" }),
            "d" => Cell {
                date: true,
                ..Cell::plain(v.trim_end_matches('Z').replace('T', " "))
            },
            "" | "n" => {
                let Ok(num) = v.parse::<f64>() else {
                    return Ok(Cell::plain(v));
                };
                let idx = n.number::<usize>("s").unwrap_or(0);
                if let Some(&(true, elapsed)) = self.dates.get(idx) {
                    Cell {
                        date: true,
                        ..Cell::plain(
                            ss::date_serial(num, self.mac, false, elapsed)
                                .unwrap_or_else(|| "#VALUE!".into()),
                        )
                    }
                } else {
                    let text = if !v.contains(['e', 'E', '.']) {
                        v.parse::<i128>()
                            .map_or_else(|_| v.to_owned(), |n| n.to_string())
                    } else {
                        docvortex_schema::compact_json(&num)?
                    };
                    Cell {
                        number: Some(num),
                        ..Cell::plain(text)
                    }
                }
            }
            _ => Cell::plain(v),
        })
    }
    /// 稀疏读取实际行列，不将远端样式或空单元格当作有值锚点。
    fn populate(
        &self,
        sheet: &mut Sheet,
        root: Node<'_, '_>,
        rels: &[Relation],
        embedded: bool,
    ) -> Result<()> {
        let mut row_idx = 0;
        for row in root
            .child("sheetData")
            .into_iter()
            .flat_map(|p| p.children())
            .filter(|n| n.name() == "row")
        {
            row_idx = row
                .number::<i64>("r")
                .and_then(|r| r.checked_sub(1))
                .unwrap_or(row_idx);
            let mut col = 0;
            for n in row.children().filter(|v| v.name() == "c") {
                let addr = match n.attr("r") {
                    Some(reference) => {
                        let Some(pos) = ss::address(reference) else {
                            continue;
                        };
                        pos
                    }
                    None => (row_idx, col),
                };
                col = addr.1 + 1;
                let cell = self.cell(n)?;
                if cell.value.is_some() {
                    sheet.cells.insert(addr, cell);
                }
            }
            row_idx = row_idx.saturating_add(1);
        }
        if embedded {
            return Ok(());
        }
        let mut merged = HashSet::new();
        for r in &sheet.merges {
            for row in r.top..=r.bottom {
                for col in r.left..=r.right {
                    if (row, col) != (r.top, r.left) {
                        merged.insert((row, col));
                        sheet.cells.remove(&(row, col));
                    }
                }
            }
        }
        for node in root.descendants().filter(|n| n.name() == "hyperlink") {
            let Some(reference) = ss::range(node.attr_s("ref")) else {
                continue;
            };
            if reference.area() > crate::ole::MAX_GRID_SLOTS {
                return Err(DocumentError::limit(
                    "Spreadsheet hyperlink range exceeds its grid budget",
                    None,
                ));
            }
            let url = if let Some(id) = opc::relation_id(node) {
                rels.iter()
                    .find(|r| r.id == id)
                    .map(|r| r.target.clone())
                    .unwrap_or_default()
            } else {
                node.attr("location")
                    .map_or_else(String::new, |s| format!("#{s}"))
            };
            if url.is_empty() {
                continue;
            }
            for row in reference.top..=reference.bottom {
                for col in reference.left..=reference.right {
                    if merged.contains(&(row, col)) {
                        continue;
                    }
                    let cell = sheet.cells.entry((row, col)).or_insert_with(|| {
                        Cell::plain(if opc::relation_id(node).is_some() {
                            url.as_str()
                        } else {
                            node.attr_s("location")
                        })
                    });
                    cell.link = Some(url.clone());
                }
            }
        }
        Ok(())
    }
}

/// 读取工作簿。嵌入图表只取单元格值，完整工作表同时保留合并与超链接语义。
pub fn load(pkg: &Package<'_>, embedded: bool) -> Result<Book> {
    let main = main(pkg)?;
    let wb = pkg.xml(&main, MAX_PART)?;
    let tree = xml(&wb, &main)?;
    let root = tree.root_element();
    let mac = matches!(
        root.child("workbookPr").and_then(|v| v.attr("date1904")),
        Some("1" | "true")
    );
    let rels = opc::relations(pkg, &main)?;
    let strings = Strings::load(pkg, &rels, mac, embedded)?;
    let mut budget = MergeBudget::default();
    let mut sheets = vec![];
    for n in root
        .descendants()
        .filter(|e| e.name() == "sheet" && e.parent().is_some_and(|n| n.name() == "sheets"))
    {
        let Some(id) = opc::relation_id(n) else {
            continue;
        };
        for rel in rels
            .iter()
            .filter(|r| r.id == id && r.kind != "chartsheet" && pkg.contains(&r.target))
        {
            let part = &rel.target;
            let body = pkg.xml(part, MAX_PART)?;
            let doc = xml(&body, part)?;
            let mut s = Sheet {
                title: n.attr_s("name").to_owned(),
                part: part.clone(),
                hidden: !matches!(n.attr_s("state"), "" | "visible"),
                ..Default::default()
            };
            budget.validate(&mut s, doc.root_element())?;
            let links = if embedded {
                vec![]
            } else {
                opc::relations(pkg, part)?
            };
            strings.populate(&mut s, doc.root_element(), &links, embedded)?;
            sheets.push(s)
        }
    }
    Ok(Book { sheets })
}
