//! 段落结合结构标签和物理版面，区分内嵌编号、候选图表及明确的换行。
use super::*;

enum Part<'a> {
    Text(Spans, Members<'a>),
    Block(Value),
}
/// 按角色映射还原标题。首段必须几何独立，且下一段属于不同节点。
fn restore_heading(n: &Node, blocks: &mut [Value]) {
    static ROLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^_?(?:section[ _-]*)?(?:([1-9])?[ _-]*heading|heading[ _-]*([1-9]))$")
            .unwrap()
    });
    let Some(m) = ROLE.captures(&n.raw_role) else {
        return;
    };
    let first = &blocks[0];
    let follow = &blocks[1];
    let (Some(a), Some(b)) = (bbox(&first["bbox"]), bbox(&follow["bbox"])) else {
        return;
    };
    let count = inline_span_plain_text(array(&first["content"]))
        .chars()
        .count();
    if first[KEY]["node_id"] != n.identity
        || follow[KEY]["node_id"] == n.identity
        || follow["type"] != "text"
        || !(1..=160).contains(&count)
        || a[3] >= b[1]
        || a[0] > b[0] + 0.012
        || a[3] - a[1] > 0.06
    {
        return;
    }
    let level = m
        .get(1)
        .or_else(|| m.get(2))
        .and_then(|x| x.as_str().parse::<usize>().ok())
        .unwrap_or(1);
    blocks[0]["type"] = "paragraph_title".into();
    blocks[0]["level"] = (level + 1).min(6).into();
}
/// 连续子段具有相同项目符和悬挂缩进时，将它们合并到保留原身份的列表。
fn group(n: &Node, blocks: Blocks) -> Blocks {
    let indents = n
        .nodes()
        .filter(|v| v.role == "P")
        .filter_map(|v| {
            let layout = v.attributes.get("Layout")?;
            let (a, b) = (
                layout["StartIndent"].as_f64()?,
                layout["TextIndent"].as_f64()?,
            );
            (a > b).then_some((v.identity.as_str(), (a, b)))
        })
        .collect::<HashMap<_, _>>();
    if indents.len() < 2 {
        return blocks;
    }
    let key = |b: &Value| {
        if b["type"] != "text" {
            return None;
        }
        let &indent = indents.get(string(&b[KEY]["node_id"]))?;
        let text = inline_span_plain_text(array(&b["content"]));
        let mut chars = text.trim_start_matches(is_space).chars();
        let bullet = chars.next()?;
        (matches!(bullet, '•' | '▪' | '◦' | '‣') && chars.any(|v| !is_space(v)))
            .then_some((bullet, indent))
    };
    let mut it = blocks.into_iter().peekable();
    let mut out = vec![];
    while let Some(first) = it.next() {
        let Some(k) = key(&first) else {
            out.push(first);
            continue;
        };
        let mut items = vec![first];
        while it.peek().and_then(key) == Some(k) {
            items.push(it.next().unwrap())
        }
        if items.len() < 2 {
            out.extend(items);
            continue;
        }
        let b = items
            .iter()
            .filter_map(|v| bbox(&v["bbox"]))
            .reduce(geo::union_pair);
        let first = &items[0][KEY];
        out.push(json!({"type":"list","content":items,"bbox":b,"_pdf_structure":{"node_id":n.identity,"logical_id":first["logical_id"],"order":first["order"]},"_paragraph_boundary":true}))
    }
    out
}

impl<'a> Assembler<'a> {
    /// 子段落只有在短编号紧贴前后字形时可作为行内文字，不可吞掉独立的编号段。
    fn inline_number(&mut self, parent: &Node, child: &Node) -> R<bool> {
        static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{1,4}[.)]?$").unwrap());
        if child.role != "P" || child.actual_text.is_some() {
            return Ok(false);
        }
        let m = self.objects(child)?;
        let chars = m
            .iter()
            .flat_map(|v| &v.chars)
            .filter(|c| visible(c))
            .take(6)
            .collect::<Vec<_>>();
        if !NUMBER.is_match(&chars.iter().map(|c| c.text.as_str()).collect::<String>()) {
            return Ok(false);
        }
        let ids = m.iter().map(|v| v.index).collect::<HashSet<_>>();
        let mut seen = false;
        let mut previous = None;
        for obj in self.objects(parent)? {
            if ids.contains(&obj.index) {
                seen = true;
                continue;
            }
            if !seen {
                previous = obj.chars.iter().rev().find(|c| visible(c)).or(previous);
                continue;
            }
            let Some(next) = obj.chars.iter().find(|c| visible(c)) else {
                continue;
            };
            return Ok(neighbors(chars.last().unwrap(), next)
                && previous.map_or_else(
                    || next.text.chars().all(ucd::is_alpha),
                    |prev| neighbors(prev, chars[0]),
                ));
        }
        Ok(false)
    }
    /// 沿结构树次序收集行内片段。段内遇到图表或独立语义块时为两侧文字保留边界。
    fn parts(&mut self, n: &Node, paragraph: Option<&Node>, out: &mut Vec<Part<'a>>) -> R<()> {
        let role = n.role.as_str();
        if role == "Artifact" {
            return Ok(());
        }
        if role == "Formula" && self.formula(n)?.is_some() || n.actual_text.is_some() {
            out.push(Part::Text(self.spans(n)?, self.objects(n)?));
            return Ok(());
        }
        if matches!(role, "Figure" | "Table") {
            out.extend(self.emit(n)?.into_iter().map(Part::Block));
            return Ok(());
        }
        if role == "Formula" {
            let s = self.spans(n)?;
            if s.is_empty() {
                out.extend(self.emit(n)?.into_iter().map(Part::Block))
            } else {
                out.push(Part::Text(s, self.objects(n)?))
            }
            return Ok(());
        }
        if matches!(role, "Link" | "Strong" | "Em" | "Code")
            || n.attributes
                .get("Layout")
                .is_some_and(|v| truth(&v["TextDecorationType"]) || truth(&v["BaselineShift"]))
        {
            out.push(Part::Text(self.spans(n)?, self.objects(n)?));
            return Ok(());
        }
        for c in &n.children {
            match c {
                Child::Node(v) => {
                    let block =
                        matches!(v.role.as_str(), "P" | "L" | "H" | "Title") || heading(&v.role);
                    if let Some(p) = paragraph
                        && block
                        && !self.inline_number(p, v)?
                    {
                        out.extend(self.emit(v)?.into_iter().map(Part::Block))
                    } else {
                        self.parts(v, paragraph, out)?
                    }
                }
                Child::Content(c) => {
                    let Some(mut m) = self.referenced(c) else {
                        continue;
                    };
                    if paragraph.is_some() && !self.trailing.is_empty() {
                        let mut pairs = vec![];
                        for obj in m {
                            pairs.push(obj);
                            if let Some(&extra) = self.trailing.get(&obj.index) {
                                pairs.push(extra)
                            }
                        }
                        m = pairs;
                    }
                    let s = self.object_spans(&m, false);
                    out.push(Part::Text(s, m))
                }
            }
        }
        Ok(())
    }
    /// 成员自身明确指定的换行具有优先权，PDFium 推断的生成字符不作为换段依据。
    fn explicit(&mut self, n: &Node, s: &[Value], m: &[&Object]) -> R<bool> {
        if s.iter()
            .any(|v| matches!(string(&v["type"]), "line_break" | "hard_break"))
        {
            return Ok(true);
        }
        let br = |v: &str| v.contains(['\r', '\n']);
        if !br(&inline_span_plain_text(s)) {
            return Ok(false);
        }
        if m.iter().any(|v| {
            v.chars
                .iter()
                .any(|c| c.is_generated != Some(true) && br(&c.text))
                || v.marks.iter().any(|mark| mark.2.as_deref().is_some_and(br))
        }) {
            return Ok(true);
        }
        let indices = m.iter().map(|v| v.index).collect::<HashSet<_>>();
        let mut pending = vec![n];
        while let Some(v) = pending.pop() {
            if v.actual_text.as_deref().is_some_and(br)
                && self.objects(v)?.iter().any(|o| indices.contains(&o.index))
            {
                return Ok(true);
            }
            pending.extend(v.nodes())
        }
        Ok(false)
    }
    /// 校验一段连续文字的物理分行，必要时释放误合并的整段并保存诊断，不影响同节点的其他段。
    fn flush(
        &mut self,
        n: &Node,
        kind: &str,
        spans: &[Value],
        m: &[&Object],
        out: &mut Blocks,
    ) -> R<()> {
        if spans.is_empty() {
            return Ok(());
        }
        let plain = n.actual_text.is_none();
        let content = if plain { fold(spans)? } else { spans.to_vec() };
        let size = self.page.size;
        let mut lines = vec![];
        if n.role == "P"
            && let Some(b) = bounds(m).and_then(|b| normalized(b, size))
            && (self.layout || plain)
        {
            lines = physical::lines(m);
            if plain
                && b[3] - b[1] >= 0.22
                && inline_span_plain_text(&content)
                    .chars()
                    .filter(|&c| !is_space(c))
                    .take(250)
                    .count()
                    >= 250
                && !self.explicit(n, spans, m)?
                && let Some(reason) = physical::collapse(&lines, size[1])
            {
                self.pending.flattened.extend(m.iter().map(|o| o.index));
                self.pending.diagnostics.push(Diagnostic::new(
                    "pdf_structure_flattened_p_fallback",
                    format!("node={}: {reason}", n.identity),
                    Some(self.page.page_index),
                ));
                return Ok(());
            }
        }
        let mut block = self.block(n, kind, Value::Array(content), None, m)?;
        if lines.len() >= 4 && plain && kind == "text" && !self.explicit(n, spans, m)? {
            let mut pieces = vec![];
            for piece in physical::split(&lines, array(&block["content"]), m)? {
                let owned = piece.members.iter().collect::<Vec<_>>();
                let mut item = self.block(n, kind, Value::Array(piece.content), None, &owned)?;
                if self.layout {
                    item["_tagged_line_boxes"] = json!(
                        piece
                            .lines
                            .iter()
                            .map(|v| normalized(v.b, size))
                            .collect::<Vec<_>>()
                    )
                }
                pieces.push(item)
            }
            if !pieces.is_empty() {
                block["_tagged_paragraph_parts"] = pieces.into()
            }
        }
        if self.layout && lines.len() > 1 {
            block["_tagged_line_boxes"] = json!(
                lines
                    .iter()
                    .filter_map(|l| normalized(l.b, size))
                    .collect::<Vec<_>>()
            )
        }
        self.pending
            .punctuation
            .extend(m.iter().filter(|v| v.mcid == -1).map(|v| v.index));
        out.push(block);
        Ok(())
    }
    /// 将段内图表两侧的文本分别物化，再处理角色映射及子列表。
    pub(super) fn paragraph(&mut self, n: &Node, kind: &str) -> R<Blocks> {
        let mut parts = vec![];
        self.parts(n, (n.role == "P").then_some(n), &mut parts)?;
        let (mut spans, mut m, mut out) = (vec![], vec![], vec![]);
        for part in parts {
            match part {
                Part::Text(s, objects) => {
                    extend_inline_spans(&mut spans, s);
                    m.extend(objects)
                }
                Part::Block(b) => {
                    self.flush(n, kind, &spans, &m, &mut out)?;
                    spans.clear();
                    m.clear();
                    out.push(b)
                }
            }
        }
        self.flush(n, kind, &spans, &m, &mut out)?;
        if n.role != "P" || out.len() < 2 {
            return Ok(out);
        }
        restore_heading(n, &mut out);
        Ok(group(n, out))
    }
}
