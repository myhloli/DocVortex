//! 列表与普通文档流。标题、独立图表及主页面切换都可能将一组列表分为多段。
use super::*;
#[derive(Default)]
struct Fragment {
    items: Vec<Value>,
    notes: Vec<Flow>,
    start: usize,
}
impl Fragment {
    /// 保持当前片段的起始编号，先写正文再按顺序释放排队中的注释。
    fn flush(&mut self, out: &mut Vec<Flow>, level: Option<Level>, depth: usize) {
        if !self.items.is_empty() {
            let content = std::mem::take(&mut self.items);
            if let Some(l) = level {
                let mut v = json!({"type":"list","attribute":if l.ordered{"ordered"}else{"unordered"},"ilevel":depth,"content":content});
                if l.ordered {
                    v["start"] = self.start.into()
                }
                out.push(Flow::Block(v))
            } else {
                out.extend(content.into_iter().map(Flow::Block))
            }
        }
        out.append(&mut self.notes)
    }
}
/// 合并单个项目中的所有凭文字表达的段落，其余复合对象在列表外保持原位置。
fn consume(v: Value, text: &mut Vec<Value>, nested: &mut Vec<Value>, lifted: &mut Vec<Flow>) {
    if matches!(
        v["type"].as_str(),
        Some("text" | "ref_text" | "doc_title" | "paragraph_title")
    ) && let Some(items) = v["content"].as_array()
    {
        if !items.is_empty() {
            if !text.is_empty() {
                append_text_span(text, "\n", &[])
            }
            extend_inline_spans(text, items.iter().cloned())
        }
    } else if v["type"] == "list" {
        nested.push(v)
    } else {
        lifted.push(Flow::Block(v))
    }
}
impl Parser<'_, '_, '_, '_> {
    /// 读取列表项目时共用样式与显式 ID 续号，表头不消耗序号。
    fn items(
        &mut self,
        n: Node<'_, '_>,
        items: &[Node<'_, '_>],
        depth: usize,
        style: &str,
        emit: bool,
    ) -> Result<Vec<Flow>> {
        let level = self.styles.level(style, depth);
        let key = (style.to_owned(), depth);
        let mut start = self
            .ids
            .get(n.attr(TEXT, "continue-list"))
            .copied()
            .or_else(|| {
                (n.attr(TEXT, "continue-numbering") == "true")
                    .then(|| self.counters.get(&key).copied())
                    .flatten()
            })
            .unwrap_or_else(|| level.map_or(1, |v| v.start));
        let mut out = vec![];
        let mut group = Fragment {
            start,
            ..Default::default()
        };
        let mut active = None;
        let mut count = 0;
        for item in items {
            let header = item.tag() == (TEXT, "list-header");
            if !header
                && count == 0
                && let Ok(v) = item.attr(TEXT, "start-value").trim().parse::<i64>()
            {
                start = v.max(0) as usize;
                group.start = start
            }
            if emit
                && let Some(requested) = item
                    .children()
                    .find(|c| matches!(c.tag(), (TEXT, "p" | "h")))
                    .and_then(|p| self.styles.master_name(p.attr(TEXT, "style-name")))
                && Some(requested) != active
            {
                group.flush(&mut out, level, depth);
                out.push(Flow::Master(requested.into()));
                active = Some(requested);
                group.start = start.saturating_add(count)
            }
            if !header {
                count += 1
            }
            let mut text = vec![];
            let mut nested = vec![];
            let mut lifted = vec![];
            for c in item.children().filter(Node::is_element) {
                match c.tag() {
                    (TEXT, "p" | "h") => {
                        for f in self.paragraph(c)? {
                            match f {
                                Flow::Block(v) => consume(v, &mut text, &mut nested, &mut lifted),
                                Flow::Note(s) if !emit => self.notes.push(s),
                                _ => group.notes.push(f),
                            }
                        }
                    }
                    (TEXT, "list") => {
                        let flow = self.list(c, depth + 1, style, emit)?;
                        if flow.iter().all(|f| {
                            matches!(f, Flow::Note(_))
                                || matches!(f,Flow::Block(v)if v["type"]=="list")
                        }) {
                            for f in flow {
                                if let Flow::Block(v) = f {
                                    nested.push(v)
                                } else {
                                    group.notes.push(f)
                                }
                            }
                        } else {
                            lifted.extend(flow)
                        }
                    }
                    _ => {
                        for v in self.container(c)? {
                            consume(v, &mut text, &mut nested, &mut lifted)
                        }
                    }
                }
            }
            if !text.is_empty() {
                group.items.push(json!({"type":"text","content":text}))
            }
            group.items.extend(nested);
            if !lifted.is_empty() {
                group.flush(&mut out, level, depth);
                out.extend(lifted);
                group.start = start.saturating_add(count)
            }
        }
        group.flush(&mut out, level, depth);
        let next = start.saturating_add(count);
        self.counters.insert(key, next);
        let id = n.attr(XML, "id");
        if !id.is_empty() {
            self.ids.insert(id.into(), next);
        }
        Ok(out)
    }
    /// 含标题的项目单独提升为带编号样式的标题，普通项目按连续范围处理。
    pub fn list(
        &mut self,
        n: Node<'_, '_>,
        depth: usize,
        inherited: &str,
        emit: bool,
    ) -> Result<Vec<Flow>> {
        let style = n
            .attribute((TEXT, "style-name"))
            .filter(|v| !v.is_empty())
            .unwrap_or(inherited);
        let items = n
            .children()
            .filter(|c| matches!(c.tag(), (TEXT, "list-item" | "list-header")))
            .collect::<Vec<_>>();
        if n.find(TEXT, "h").is_none() {
            return self.items(n, &items, depth, style, emit);
        }
        let mut active = None;
        let mut out = vec![];
        let mut start = 0;
        for (i, item) in items.iter().enumerate() {
            if item.find(TEXT, "h").is_none() {
                continue;
            }
            if i > start {
                out.extend(self.items(n, &items[start..i], depth, style, emit)?)
            }
            start = i + 1;
            for c in item.children().filter(Node::is_element) {
                match c.tag() {
                    (TEXT, "p" | "h") => {
                        if emit
                            && let Some(name) = self.styles.master_name(c.attr(TEXT, "style-name"))
                            && active != Some(name)
                        {
                            active = Some(name);
                            out.push(Flow::Master(name.to_owned()))
                        }
                        for mut f in self.paragraph(c)? {
                            if let Flow::Note(s) = &mut f
                                && !emit
                            {
                                self.notes.push(std::mem::take(s));
                                continue;
                            }
                            if let Flow::Block(v) = &mut f
                                && c.tag() == (TEXT, "h")
                                && v["type"] == "paragraph_title"
                            {
                                v["is_numbered_style"] = true.into()
                            }
                            out.push(f)
                        }
                    }
                    (TEXT, "list") => out.extend(self.list(c, depth + 1, style, emit)?),
                    _ => out.extend(self.element(c)?.into_iter().map(Flow::Block)),
                }
            }
        }
        if start < items.len() {
            out.extend(self.items(n, &items[start..], depth, style, emit)?)
        }
        Ok(out)
    }
    /// 目录只提取可见叶子，注释保留在当前故事中。
    fn index(&mut self, n: Node<'_, '_>) -> Result<Vec<Value>> {
        let mut leaves = vec![];
        for p in n
            .descendants()
            .filter(|p| matches!(p.tag(), (TEXT, "p" | "h")))
        {
            for item in self.paragraph(p)? {
                match item {
                    Flow::Note(s) => self.notes.push(s),
                    Flow::Block(v)
                        if v["content"].as_array().is_some_and(|a| !a.is_empty())
                            || v["content"].as_str().is_some_and(|s| !s.is_empty()) =>
                    {
                        leaves.push(json!({"type":"text","content":v["content"]}))
                    }
                    _ => (),
                }
            }
        }
        if leaves.is_empty() {
            return Ok(vec![]);
        }
        Ok(vec![json!({"type":"index","ilevel":0,"content":leaves})])
    }
    /// 空表不生成结构块。
    pub fn table(&mut self, n: Node<'_, '_>) -> Result<Option<Value>> {
        Ok(Grid::read(self, n)?
            .html()
            .map(|s| json!({"type":"table","content":s})))
    }
    /// 普通容器中的段落、列表、注释、图表和目录按源顺序分发。
    pub fn element(&mut self, n: Node<'_, '_>) -> Result<Vec<Value>> {
        match n.tag() {
            (TEXT, "p" | "h" | "list") => {
                let mut blocks = vec![];
                let flow = if n.tag() == (TEXT, "list") {
                    self.list(n, 0, "", false)?
                } else {
                    self.paragraph(n)?
                };
                for f in flow {
                    match f {
                        Flow::Block(v) => blocks.push(v),
                        Flow::Note(s) => self.notes.push(s),
                        _ => (),
                    }
                }
                Ok(blocks)
            }
            (OFFICE, "annotation") => {
                let s = flatten(&self.container(n)?);
                if !s.trim().is_empty() {
                    self.notes.push(s.trim().into())
                }
                Ok(vec![])
            }
            (TABLE, "table") => Ok(self.table(n)?.into_iter().collect()),
            (DRAW, "frame") => self.frame_blocks(n),
            (TEXT, "section" | "index-body" | "index-title") | (DRAW, "g" | "custom-shape") => {
                self.container(n)
            }
            (
                TEXT,
                "table-of-content" | "alphabetical-index" | "bibliography" | "illustration-index",
            ) => self.index(n),
            _ => Ok(vec![]),
        }
    }
    /// 遍历直接元素子节点，未知扩展不会扁平化为正文。
    pub fn container(&mut self, n: Node<'_, '_>) -> Result<Vec<Value>> {
        let mut out = vec![];
        for c in n.children().filter(Node::is_element) {
            out.extend(self.element(c)?)
        }
        Ok(out)
    }
}
