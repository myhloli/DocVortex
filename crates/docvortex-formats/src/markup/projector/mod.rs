//! 以来源顺序处理文字、内联语义和版面块，图片前后文字不可交换。
use super::*;
use docvortex_common::content::spans::*;
use docvortex_schema::{Result, invalid};
use serde_json::{Value, json};
use std::collections::HashMap;
mod inline;
mod lists;
mod table;
mod visual;

#[derive(Default, Debug)]
struct Inline {
    spans: Vec<Value>,
    sources: Vec<NodeId>,
}
impl Inline {
    /// 按旧版协议合并同样式文字，保留作为回链目标的来源集合。
    fn extend(&mut self, other: Self) {
        self.sources.extend(other.sources);
        extend_inline_spans(&mut self.spans, other.spans)
    }
    /// 裁剪段首尾空白，保留文字之外的行内原子。
    fn strip(mut self) -> Result<Self> {
        self.spans = strip_span_dicts(&self.spans)?;
        if self.spans.is_empty() {
            self.sources.clear()
        }
        Ok(self)
    }
    /// 生成独立的行内节点段，不注册来源。
    fn new(spans: Vec<Value>) -> Self {
        Self {
            spans,
            sources: vec![],
        }
    }
    /// 把文字及来源一起移动到块中，后续转换不再拷贝图片字符串。
    fn text_block(self) -> Block {
        let mut raw = json!({"type":"text"});
        raw["content"] = Value::Array(self.spans);
        Block {
            raw,
            sources: self.sources,
        }
    }
}
#[derive(Debug)]
struct Block {
    raw: Value,
    sources: Vec<NodeId>,
}
impl Block {
    /// 建立一个不带隐藏来源字段的协议块。
    fn new(raw: Value) -> Self {
        Self {
            raw,
            sources: vec![],
        }
    }
    /// 生成不带内联样式的文字或题注。
    fn simple(kind: &str, value: &str) -> Self {
        Self::new(json!({"type":kind,"content":text_spans(value,&[])}))
    }
    /// 读取原始块判别字段。
    fn kind(&self) -> &str {
        self.raw["type"].as_str().unwrap_or_default()
    }
}
type Blocks = Vec<Block>;
#[derive(Debug)]
enum Segment {
    Inline(Inline),
    Block(Block),
}
/// 拼接连续行内片段，遇到页面块保留分段。
fn push(output: &mut Vec<Segment>, s: Segment) {
    match s {
        Segment::Inline(v) if v.spans.is_empty() => (),
        Segment::Inline(v) => {
            if let Some(Segment::Inline(last)) = output.last_mut() {
                last.extend(v)
            } else {
                output.push(Segment::Inline(v))
            }
        }
        other => output.push(other),
    }
}
/// 生成经 HTML 空白规整后的文字。
fn text(value: &str, style: TextStyle) -> Inline {
    Inline::new(text_spans(&clean(value), &style.names()))
}
/// 将当前段关闭为文字块，空白段不单独占位。
fn flush(out: &mut Blocks, content: &mut Inline) -> Result<()> {
    let value = std::mem::take(content).strip()?;
    if !value.spans.is_empty() {
        out.push(value.text_block())
    }
    Ok(())
}

pub struct Projector<'a> {
    pub tree: &'a Markup,
    pub css: &'a Stylesheet,
    pub resources: &'a mut dyn Resources,
    pub single_title: bool,
    pub emitted: bool,
    pub track: bool,
    pub sources: HashMap<NodeId, usize>,
}
impl<'a> Projector<'a> {
    /// 每一页使用独立来源表，外部资源上下文可由同一文档共享。
    pub fn new(tree: &'a Markup, css: &'a Stylesheet, resources: &'a mut dyn Resources) -> Self {
        Self {
            tree,
            css,
            resources,
            single_title: false,
            emitted: false,
            track: false,
            sources: HashMap::new(),
        }
    }
    /// 解析根容器并生成反向引用所需的首个可用文字块位置。
    pub fn convert(&mut self, id: NodeId) -> Result<Vec<Value>> {
        self.sources.clear();
        let style = self.css.resolve(&self.tree[id], Style::default());
        if style.subtree_hidden {
            return Ok(vec![]);
        }
        let mut blocks = if self.is_figure(id) {
            self.figure(id, style)?
        } else {
            self.container(id, style)?
        };
        self.bind(id, &mut blocks, style);
        let mut out = Vec::with_capacity(blocks.len());
        for b in blocks {
            if self.track && b.kind() == "text" {
                for source in b.sources {
                    self.sources.entry(source).or_insert(out.len());
                }
            }
            out.push(b.raw)
        }
        Ok(out)
    }
    /// SVG spine 不创建人工正文容器。
    pub fn convert_svg(&mut self, id: NodeId) -> Result<Vec<Value>> {
        let style = self.css.resolve(&self.tree[id], Style::default());
        if style.subtree_hidden {
            return Ok(vec![]);
        }
        Ok(self.svg(id, style)?.into_iter().map(|b| b.raw).collect())
    }
    /// 限定为行内节点的协议字段，遇到块内容拒绝精确解码。
    pub fn project_inline(&mut self, id: NodeId) -> Result<Vec<Value>> {
        let style = self.css.resolve(&self.tree[id], Style::default());
        if style.subtree_hidden {
            return Ok(vec![]);
        }
        let mut inline = Inline::default();
        for seg in self.children(id, style)? {
            match seg {
                Segment::Inline(v) => inline.extend(v),
                Segment::Block(_) => {
                    return Err(invalid(
                        "inline projection produced unexpected block content",
                    ));
                }
            }
        }
        Ok(inline.strip()?.spans)
    }
    /// 一处容器来源只绑定首个非空普通段落。
    fn bind(&self, id: NodeId, blocks: &mut [Block], style: Style) {
        if self.track
            && !style.hidden()
            && element_id(&self.tree[id]).is_some()
            && let Some(b) = blocks.iter_mut().find(|b| {
                b.kind() == "text" && b.raw["content"].as_array().is_some_and(|s| !s.is_empty())
            })
        {
            b.sources.push(id)
        }
    }
    /// 布局块截断前一个文字片段，纯行内元素按原序合并。
    fn container(&mut self, id: NodeId, style: Style) -> Result<Blocks> {
        let mut out = vec![];
        let mut inline = Inline::default();
        for &i in &self.tree[id].children {
            let n = &self.tree[i];
            if n.name == "#text" {
                if !style.visibility_hidden {
                    inline.extend(text(&n.value, style.text))
                }
            } else if block_tag(name(n)) {
                flush(&mut out, &mut inline)?;
                out.extend(self.block(i, style)?)
            } else if n.is_element() {
                for seg in self.inline(i, style)? {
                    match seg {
                        Segment::Inline(v) => inline.extend(v),
                        Segment::Block(b) => {
                            flush(&mut out, &mut inline)?;
                            out.push(b)
                        }
                    }
                }
            }
        }
        flush(&mut out, &mut inline)?;
        Ok(out)
    }
    /// 按可见性与语义分派，保持脚注优先及代码块空白。
    fn block(&mut self, id: NodeId, parent: Style) -> Result<Blocks> {
        let n = &self.tree[id];
        let tag = name(n);
        let style = self.css.resolve(n, parent);
        if style.subtree_hidden || skipped(tag) || tag == "hr" {
            return Ok(vec![]);
        }
        let mut blocks = if self.resources.anchors().notes.contains_key(&id) {
            self.note(id, style)?
        } else {
            match tag {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" => self.textual(id, style, tag)?,
                "ul" | "ol" => {
                    let (mut lists, extras) = self.list(id, style)?;
                    lists.extend(extras);
                    lists
                }
                "table" => self.table(id, style)?,
                "pre" => {
                    let content = self.visible(id, style);
                    if content.trim().is_empty() {
                        vec![]
                    } else {
                        let mut b = json!({"type":"code","content":content});
                        if let Some(lang) = self.code_hint(id) {
                            b["guess_lang"] = lang.into();
                        }
                        vec![Block::new(b)]
                    }
                }
                "math" if style.visibility_hidden => vec![],
                "math" => {
                    if let Some(f) = formula::extract(self.tree, id) {
                        vec![Block::new(json!({"type":"equation","content":f.latex}))]
                    } else {
                        let value = plain(&self.visible(id, style));
                        if value.is_empty() {
                            vec![]
                        } else {
                            vec![Block::simple("text", &value)]
                        }
                    }
                }
                "svg" => self.svg(id, style)?,
                _ if self.is_figure(id) => self.figure(id, style)?,
                _ => self.container(id, style)?,
            }
        };
        self.bind(id, &mut blocks, style);
        Ok(blocks)
    }
    /// 标题中夹杂图片时仅第一段使用标题语义。
    fn textual(&mut self, id: NodeId, style: Style, tag: &str) -> Result<Blocks> {
        let mut blocks = vec![];
        let mut emitted = false;
        for seg in self.children(id, style)? {
            match seg {
                Segment::Block(b) => blocks.push(b),
                Segment::Inline(value) => {
                    let mut value = value.strip()?;
                    if value.spans.is_empty() {
                        continue;
                    }
                    if !emitted
                        && self.track
                        && !style.visibility_hidden
                        && element_id(&self.tree[id]).is_some()
                    {
                        value.sources.push(id)
                    }
                    let mut block = value.text_block();
                    if !emitted && tag.starts_with('h') {
                        if tag == "h1" && (!self.single_title || !self.emitted) {
                            block.raw["type"] = "doc_title".into();
                            block.raw["level"] = 1.into();
                            self.emitted = true
                        } else {
                            block.raw["type"] = "paragraph_title".into();
                            block.raw["level"] = (tag.as_bytes()[1] - b'0').clamp(2, 6).into();
                            block.raw["is_numbered_style"] = false.into()
                        }
                        if let Some(anchor) = self.resources.anchors().headings.get(&id) {
                            block.raw["anchor"] = anchor.clone().into()
                        }
                    }
                    blocks.push(block);
                    emitted = true
                }
            }
        }
        Ok(blocks)
    }
    /// 脚注中的图片、表格等保留原语义，首个脚注段提供跳转目标。
    fn note(&mut self, id: NodeId, style: Style) -> Result<Blocks> {
        let mut blocks = self.container(id, style)?;
        let mut anchor = self.resources.anchors().notes.get(&id);
        for block in &mut blocks {
            if block.kind() == "text"
                && block.raw["content"]
                    .as_array()
                    .is_some_and(|s| !s.is_empty())
            {
                block.raw["type"] = "page_footnote".into();
                if let Some(a) = anchor.take() {
                    block.raw["anchor"] = a.clone().into()
                }
            }
        }
        Ok(blocks)
    }
    /// 读取按 CSS 可见性过滤后的原始文字。
    fn visible(&self, i: NodeId, s: Style) -> String {
        visible(self.tree, i, self.css, s)
    }
}
/// HTML 与 SVG 的链接地址字段有明确优先级。
fn href(n: &MarkupNode) -> &str {
    n.attr("href")
        .filter(|s| !s.is_empty())
        .or_else(|| n.attr("xlink:href"))
        .unwrap_or("")
}
/// 图片来源优先选用浏览器实际显示的 src。
fn source(n: &MarkupNode) -> &str {
    n.attr("src")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| href(n))
}
