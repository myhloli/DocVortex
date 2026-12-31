//! ODT 主页面、ODS 可见工作表和 ODP 的标题优先版面顺序。
use super::*;
use frames::length;
#[derive(Default)]
struct Page {
    master: Option<String>,
    blocks: Vec<Value>,
}
/// 切换到另一个已声明的主页时才分页，当前页为空则直接改用新主页。
fn change(pages: &mut Vec<Page>, requested: &str, parser: &mut Parser<'_, '_, '_, '_>) {
    let page = pages.last_mut().unwrap();
    if page.master.as_deref().is_some_and(|n| n != requested) && !page.blocks.is_empty() {
        parser.flush_notes(&mut page.blocks);
        pages.push(Page::default())
    }
    pages.last_mut().unwrap().master = Some(requested.to_owned())
}
/// 组合形状的位置沿父级累加，备注与正文分开遍历。
fn shapes<'a, 'i>(parent: Node<'a, 'i>, offset: [f64; 2], out: &mut Vec<(Node<'a, 'i>, [f64; 2])>) {
    for c in parent.children().filter(|n| n.tag().0 == DRAW) {
        let pos = [
            offset[0] + length(c.attr(SVG, "x")),
            offset[1] + length(c.attr(SVG, "y")),
        ];
        match c.tag().1 {
            "g" => shapes(c, pos, out),
            "frame" | "custom-shape" | "rect" | "ellipse" | "caption" => out.push((c, pos)),
            _ => (),
        }
    }
}
impl<'p, 'd, 'a, 'i> Parser<'p, 'd, 'a, 'i> {
    /// 进入文档时创建解析器。表格与文本预算可以在多个故事之间共享。
    fn new(pkg: &'p mut Archive<'d>, styles: &'p Styles<'a, 'i>, budget: &'p mut Budget) -> Self {
        Self {
            pkg,
            styles,
            base: "content.xml".into(),
            notes: vec![],
            counters: HashMap::new(),
            ids: HashMap::new(),
            collect: false,
            visuals: vec![],
            anchors: HashSet::new(),
            budget,
            objects: HashSet::new(),
        }
    }
    /// 将当前页积累的脚注和批注按源顺序排到正文之后。
    fn flush_notes(&mut self, out: &mut Vec<Value>) {
        out.extend(
            self.notes
                .drain(..)
                .map(|s| json!({"type":"page_footnote","content":text_spans(&s,&[])})),
        )
    }
    /// 节容器与索引容器内的段落也可以请求新主页面。
    fn document_flow(&mut self, n: Node<'_, '_>, pages: &mut Vec<Page>) -> Result<()> {
        for c in n.children().filter(Node::is_element) {
            let items = match c.tag() {
                (TEXT, "p" | "h") => {
                    if let Some(name) = self.styles.master_name(c.attr(TEXT, "style-name")) {
                        change(pages, name, self)
                    }
                    self.paragraph(c)?
                }
                (TEXT, "section" | "index-body" | "index-title") => {
                    self.document_flow(c, pages)?;
                    continue;
                }
                (TEXT, "list") => self.list(c, 0, "", true)?,
                _ => {
                    pages.last_mut().unwrap().blocks.extend(self.element(c)?);
                    continue;
                }
            };
            for f in items {
                match f {
                    Flow::Block(v) => pages.last_mut().unwrap().blocks.push(v),
                    Flow::Note(s) => self.notes.push(s),
                    Flow::Master(name) => change(pages, &name, self),
                }
            }
        }
        Ok(())
    }
    /// 主页面内的编号与注释独立于正文，资源和展开预算仍然共享。
    fn auxiliary(&mut self, page: &mut Page) -> Result<()> {
        let Some(master) = self
            .styles
            .master(page.master.as_deref().unwrap_or_default())
        else {
            return Ok(());
        };
        self.notes.clear();
        self.counters.clear();
        self.ids.clear();
        for tag in ["header", "footer"] {
            let Some(n) = master
                .child(STYLE, tag)
                .or_else(|| master.child(STYLE, &format!("{tag}-left")))
            else {
                continue;
            };
            for mut v in self.container(n)? {
                if let Some(content) = v["content"].as_array()
                    && !inline_span_plain_text(content).trim().is_empty()
                {
                    page.blocks
                        .push(json!({"type":tag,"content":v["content"].take()}))
                }
            }
        }
        Ok(())
    }
    /// 预先搜集可对外引用的标题书签，软分页标识不产生新页。
    fn document(&mut self, body: Node<'_, '_>) -> Result<Vec<Vec<Value>>> {
        for n in body
            .document()
            .descendants()
            .filter(|v| matches!(v.tag(), (TEXT, "p" | "h")))
        {
            if (n.tag().1 == "h" || self.styles.title(n.attr(TEXT, "style-name")))
                && let Some(name) = anchor(n)
            {
                self.anchors.insert(name);
            }
        }
        let mut pages = vec![Page::default()];
        self.document_flow(body, &mut pages)?;
        self.flush_notes(&mut pages.last_mut().unwrap().blocks);
        while pages.len() > 1 && pages.last().unwrap().blocks.is_empty() {
            pages.pop();
        }
        for p in &mut pages {
            self.auxiliary(p)?
        }
        Ok(pages.into_iter().map(|v| v.blocks).collect())
    }
    /// 每个可见工作表保留独立页，只有多个非空工作表时才增加表名标题。
    fn sheets(&mut self, body: Node<'_, '_>) -> Result<Vec<Vec<Value>>> {
        self.collect = true;
        let mut sheets = vec![];
        for n in body.children().filter(|v| v.tag() == (TABLE, "table")) {
            if !self.styles.sheet(n) {
                continue;
            }
            let mut out = Grid::read(self, n)?.regions()?;
            out.append(&mut self.visuals);
            for group in n.descendants().filter(|v| v.tag() == (TABLE, "shapes")) {
                for frame in group.descendants().filter(|v| v.tag() == (DRAW, "frame")) {
                    out.extend(self.frame_blocks(frame)?.into_iter().filter(|v| {
                        matches!(v["type"].as_str(), Some("image" | "chart" | "equation"))
                    }))
                }
            }
            self.flush_notes(&mut out);
            sheets.push((n.attribute((TABLE, "name")).unwrap_or("Sheet"), out))
        }
        if sheets.iter().filter(|(_, out)| !out.is_empty()).count() > 1 {
            for (name, out) in &mut sheets {
                if !out.is_empty() {
                    out.insert(
                        0,
                        json!({"type":"paragraph_title","level":2,"content":text_spans(name,&[])}),
                    )
                }
            }
        }
        Ok(sheets.into_iter().map(|v| v.1).collect())
    }
    /// ODP 先排标题、再按纵横坐标稳定排序，讲者备注在页面脚注之后。
    fn slides(&mut self, body: Node<'_, '_>) -> Result<Vec<Vec<Value>>> {
        let mut pages = vec![];
        let mut first = true;
        for page in body.children().filter(|v| v.tag() == (DRAW, "page")) {
            if !self.styles.slide(page) {
                continue;
            }
            let mut entries = vec![];
            let mut positions = vec![];
            shapes(page, [0., 0.], &mut positions);
            for (n, [x, y]) in positions {
                let class = n.attr(PRESENT, "class");
                if matches!(class, "page-number" | "date-time" | "footer" | "header") {
                    continue;
                }
                let blocks = if n.tag().1 == "frame" {
                    self.frame_blocks(n)?
                } else {
                    self.container(n)?
                };
                if !blocks.is_empty() {
                    entries.push((matches!(class, "title" | "subtitle"), y, x, blocks))
                }
            }
            entries.sort_by(|a, b| {
                b.0.cmp(&a.0)
                    .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                    .then_with(|| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal))
            });
            let mut out = vec![];
            for (title, _, _, blocks) in entries {
                if title {
                    let text = flatten(&blocks).replace('\n', " ");
                    if !text.is_empty() {
                        out.push(json!({"type":if first{"doc_title"}else{"paragraph_title"},"level":if first{1}else{2},"content":text_spans(&text,&[])}));
                        first = false
                    }
                    out.extend(blocks.into_iter().filter(|v| {
                        matches!(v["type"].as_str(), Some("image" | "table" | "chart"))
                    }))
                } else {
                    out.extend(blocks)
                }
            }
            self.flush_notes(&mut out);
            if let Some(notes) = page.child(PRESENT, "notes") {
                let mut blocks = vec![];
                for n in notes.descendants().filter(|n| n.tag() == (DRAW, "frame")) {
                    blocks.extend(self.frame_blocks(n)?)
                }
                let s = flatten(&blocks);
                if !s.is_empty() {
                    out.push(json!({"type":"page_footnote","content":text_spans(&s,&[])}))
                }
            }
            self.flush_notes(&mut out);
            pages.push(out)
        }
        Ok(pages)
    }
}
/// 每次调用使用完整独立的解析状态，格式选择只影响主故事的语义。
pub fn predict(data: &[u8], suffix: FileSuffix) -> Result<RawPages> {
    with_document(data, suffix, |pkg, styles, body| {
        let mut budget = Budget::default();
        let mut parser = Parser::new(pkg, &styles, &mut budget);
        let mut pages = match suffix {
            FileSuffix::Odt => parser.document(body)?,
            FileSuffix::Ods => parser.sheets(body)?,
            FileSuffix::Odp => parser.slides(body)?,
            _ => return Err(malformed("unsupported document type")),
        };
        if pages.is_empty() {
            pages.push(vec![])
        }
        raw_pages(pages)
    })
}
