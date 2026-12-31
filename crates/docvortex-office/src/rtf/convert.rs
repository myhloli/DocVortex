//! 按可见内容编号注释，解析内部链接后投影正文与附属块。
use super::*;
use crate::equation::ImageDecoder;
use docvortex_common::{content::spans::*, unicode::is_digit};
use metafile_render::{MetafileSourceFormat, identify_metafile};
impl Style {
    /// 上标与下标互斥，其余样式按公共协议排序。
    fn styles(self) -> Vec<S> {
        [
            (self.bold, S::Bold),
            (self.italic, S::Italic),
            (self.underline, S::Underline),
            (self.strike, S::Strikethrough),
            (self.superscript, S::Superscript),
            (self.subscript && !self.superscript, S::Subscript),
        ]
        .into_iter()
        .filter_map(|(yes, s)| yes.then_some(s))
        .collect()
    }
}
impl Paragraph {
    /// 仅标题的首个非空书签向外发布。
    fn anchor(&self) -> Option<&str> {
        self.parts.iter().find_map(|v| {
            if let Inline::Anchor(s) = v {
                Some(s.as_str())
            } else {
                None
            }
        })
    }
    /// 标题和文档标题都优先于普通编号项。
    fn heading(&self) -> bool {
        self.title || self.outline.is_some()
    }
}
pub enum Image {
    Uri(String),
    Equation(String),
}
impl Image {
    /// 表外图片携带空的正文占位，公式直接输出语义块。
    fn block(self) -> Value {
        match self {
            Self::Uri(s) => json!({"type":"image","content":"","image_base64":s}),
            Self::Equation(tex) => json!({"type":"equation","content":tex}),
        }
    }
}
#[derive(Default)]
pub struct Converter {
    anchors: HashSet<String>,
    pub numbers: HashMap<usize, usize>,
    decoder: ImageDecoder,
}
impl Converter {
    /// 阅读顺序依次访问正文、页眉、页脚及注释中的子引用，最后补无引用批注。
    pub fn new(d: &Document) -> Self {
        let mut c = Self::default();
        c.visit(&d.blocks, true);
        c.visit(&d.headers, false);
        c.visit(&d.footers, false);
        for (_, blocks) in &d.notes {
            c.visit(blocks, false)
        }
        for i in 0..d.notes.len() {
            let n = c.numbers.len() + 1;
            c.numbers.entry(i).or_insert(n);
        }
        c
    }
    /// 以行和单元格顺序访问有界的嵌套表。
    fn visit(&mut self, blocks: &[Block], main: bool) {
        for v in blocks {
            match v {
                Block::Paragraph(p) => {
                    if main
                        && p.heading()
                        && let Some(s) = p.anchor()
                    {
                        self.anchors.insert(s.to_string());
                    }
                    for item in &p.parts {
                        if let Inline::Note(i) = item {
                            let n = self.numbers.len() + 1;
                            self.numbers.entry(*i).or_insert(n);
                        }
                    }
                }
                Block::Table(rows) => {
                    for cell in rows.iter().flat_map(|r| &r.cells) {
                        self.visit(&cell.blocks, main)
                    }
                }
                Block::Equation(_) => (),
            }
        }
    }
    /// 只有存在对应标题的文内链接才进入公共行内协议。
    pub fn segment(&self, text: &str, style: Style, url: Option<&str>) -> Segment {
        let target = url.filter(|s| s.strip_prefix('#').is_none_or(|a| self.anchors.contains(a)));
        Segment::new(text, style.styles(), target)
    }
    /// 校验声明的矢量类型，DIB 先恢复文件头，公式与图像共享同一探测缓存。
    pub fn image(&mut self, p: &Picture) -> Option<Image> {
        let (data, part) = if p.part == "pict.dib" {
            (crate::images::ensure_bmp_header(&p.data), "pict.bmp")
        } else {
            (Cow::Borrowed(p.data.as_slice()), p.part)
        };
        let want = match part {
            "pict.wmf" => Some(MetafileSourceFormat::Wmf),
            "pict.emf" => Some(MetafileSourceFormat::Emf),
            _ => None,
        };
        if want.is_some() && want != identify_metafile(&data) {
            return None;
        }
        if let Some(tex) = self
            .decoder
            .probe(&data, part, p.mime)
            .latex
            .filter(|s| !s.is_empty())
        {
            return Some(Image::Equation(tex));
        }
        self.decoder
            .preview(&data, part, p.mime, None)
            .map(Image::Uri)
    }
    /// 代码、注释和辅助区域所用的无格式文字包含可见编号和公式。
    pub fn plain(&self, parts: &[Inline]) -> String {
        let mut out = String::new();
        for v in parts {
            match v {
                Inline::Text(s, ..) | Inline::Equation(s) => out.push_str(s),
                Inline::Break => out.push('\n'),
                Inline::Note(i) => out.push_str(&format!("[{}]", self.numbers[i])),
                _ => (),
            }
        }
        out
    }
    /// 注释内各段以换行分隔，纯空内容不改变间距。
    pub fn plain_blocks(&self, blocks: &[Block]) -> String {
        blocks
            .iter()
            .map(|v| match v {
                Block::Paragraph(p) => self.plain(&p.parts),
                Block::Equation(s) => s.clone(),
                Block::Table(rows) => self.plain_table(rows),
            })
            .filter(|s| !s.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }
    /// 表格文字保留空格和空格之间的列分隔符。
    fn plain_table(&self, rows: &[Row]) -> String {
        rows.iter()
            .map(|r| {
                r.cells
                    .iter()
                    .map(|c| self.plain_blocks(&c.blocks))
                    .collect::<Vec<_>>()
                    .join(" | ")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
    /// 公式前后分别投影文字段，编号和行内文字遵循相同的合并规则。
    fn spans(&self, parts: &[Inline], prefix: Option<&str>) -> Result<Vec<Value>> {
        let mut spans = vec![];
        let mut buf = vec![];
        if let Some(s) = prefix {
            buf.push(Segment::new(format!("{s} "), vec![], None))
        }
        for item in parts {
            match item {
                Inline::Text(s, style, url) => buf.push(self.segment(s, *style, url.as_deref())),
                Inline::Break => buf.push(Segment::new("\n", vec![], None)),
                Inline::Note(i) => buf.push(Segment::new(
                    format!("[{}]", self.numbers[i]),
                    vec![S::Superscript],
                    None,
                )),
                Inline::Equation(tex) => {
                    let trim = spans.is_empty();
                    extend_inline_spans(&mut spans, rich::spans(std::mem::take(&mut buf), trim));
                    append_equation_span(&mut spans, tex)
                }
                _ => (),
            }
        }
        let trim = spans.is_empty();
        extend_inline_spans(&mut spans, rich::spans(buf, trim));
        strip_span_dicts(&spans)
    }
    /// 图片切断普通段落，段首第一个有文字的片段可以保留标题身份。
    fn paragraph(&mut self, page: &mut Vec<Value>, p: &Paragraph) -> Result<()> {
        let mut prefix = p
            .list
            .as_ref()
            .filter(|v| p.heading() && v.ordered && !v.label.is_empty())
            .map(|v| v.label.as_str());
        if prefix.is_none()
            && p.parts.iter().any(|v| matches!(v, Inline::Equation(_)))
            && !p.parts.iter().any(|v| {
                matches!(v, Inline::Note(_))
                    || matches!(v,Inline::Text(s,..)if !s.trim().is_empty())
            })
        {
            for item in &p.parts {
                if let Inline::Equation(tex) = item {
                    page.push(json!({"type":"equation","content":tex}))
                }
            }
            return Ok(());
        }
        let mut first = true;
        let mut at = 0;
        for pos in 0..=p.parts.len() {
            let img = match p.parts.get(pos) {
                Some(Inline::Image(v)) => Some(v),
                None => None,
                _ => continue,
            };
            let content = self.spans(&p.parts[at..pos], prefix.take())?;
            if !content.is_empty() {
                let mut v = if first && p.title {
                    json!({"type":"doc_title","level":1,"content":content})
                } else if first && let Some(level) = p.outline {
                    json!({"type":"paragraph_title","level":level.saturating_add(2).clamp(2,6),"is_numbered_style":false,"content":content})
                } else {
                    json!({"type":"text","content":content})
                };
                if first
                    && p.heading()
                    && let Some(name) = p.anchor()
                {
                    v["anchor"] = name.into()
                }
                page.push(v);
                first = false
            }
            if let Some(image) = img.and_then(|v| self.image(v)) {
                page.push(image.block())
            }
            at = pos + 1
        }
        Ok(())
    }
    /// 页眉页脚仅保留去重后的可见内容，纯数字页码不作为普通段落。
    fn auxiliary(&self, page: &mut Vec<Value>, kind: &str, blocks: &[Block]) -> Result<()> {
        let mut seen = HashSet::new();
        for block in blocks {
            let spans = match block {
                Block::Paragraph(p) => self.spans(&p.parts, None)?,
                Block::Table(rows) => text_spans(&self.plain_table(rows), &[]),
                Block::Equation(s) => {
                    let mut v = vec![];
                    append_equation_span(&mut v, s);
                    v
                }
            };
            let visible = inline_span_plain_text(&spans);
            if spans.is_empty()
                || !visible.is_empty() && visible.chars().all(is_digit)
                || !seen.insert(visible)
            {
                continue;
            }
            page.push(json!({"type":kind,"content":spans}))
        }
        Ok(())
    }
    /// 按照正文顺序合并连续代码块、组织列表并在尾部追加各个附属故事。
    pub fn page(&mut self, d: &Document) -> Result<Vec<Value>> {
        let mut page = vec![];
        let mut path = rich::ListPath::default();
        let mut blocks = d.blocks.iter().peekable();
        while let Some(block) = blocks.next() {
            if let Block::Paragraph(p) = block {
                if p.style == BlockStyle::Code {
                    path = Default::default();
                    let mut lines = vec![];
                    let mut images = vec![];
                    let mut para = p;
                    loop {
                        lines.push(self.plain(&para.parts).trim_end_matches('\n').to_owned());
                        for part in &para.parts {
                            if let Inline::Image(i) = part {
                                images.push(i)
                            }
                        }
                        let Some(Block::Paragraph(next)) = blocks.next_if(
                            |v| matches!(v,Block::Paragraph(p)if p.style==BlockStyle::Code),
                        ) else {
                            break;
                        };
                        para = next;
                    }
                    let lines = lines.join("\n");
                    let code = lines.trim_matches('\n');
                    if !code.is_empty() {
                        page.push(json!({"type":"code","content":code}))
                    }
                    page.extend(
                        images
                            .into_iter()
                            .filter_map(|p| self.image(p).map(Image::block)),
                    );
                    continue;
                }
                if let Some(info) = &p.list
                    && !p.heading()
                {
                    let content = self.spans(&p.parts, None)?;
                    let children = path.group(
                        &mut page,
                        Some(info.id.into()),
                        info.level,
                        info.ordered.then_some(info.start),
                    );
                    if !content.is_empty() {
                        let mut leaf = json!({"type":"text","content":content});
                        if info.ordered && !info.label.is_empty() {
                            leaf["list_label"] = info.label.as_str().into()
                        }
                        children.push(leaf)
                    }
                    for part in &p.parts {
                        if let Inline::Image(pic) = part {
                            path = Default::default();
                            page.extend(self.image(pic).map(Image::block))
                        }
                    }
                    continue;
                }
            }
            path = Default::default();
            match block {
                Block::Paragraph(p) => self.paragraph(&mut page, p)?,
                Block::Equation(tex) => page.push(json!({"type":"equation","content":tex.trim()})),
                Block::Table(rows) => {
                    page.push(json!({"type":"table","content":self.table(rows)?}))
                }
            }
        }
        self.auxiliary(&mut page, "header", &d.headers)?;
        self.auxiliary(&mut page, "footer", &d.footers)?;
        let mut notes = d.notes.iter().enumerate().collect::<Vec<_>>();
        notes.sort_by_key(|(id, _)| self.numbers[id]);
        for (i, (_, blocks)) in notes {
            let content = self.plain_blocks(blocks);
            if !content.trim().is_empty() {
                let text = format!("[{}] {}", self.numbers[&i], content.trim());
                page.push(json!({"type":"page_footnote","content":text_spans(&text,&[])}))
            }
        }
        Ok(page)
    }
}
