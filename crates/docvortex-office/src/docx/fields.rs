//! 段内文本、超链接和域。域指令从不执行，只接收书签和显示结果。
use super::*;
use docvortex_common::symbols::{office_symbol, table_symbol};
/// 保留标准 Word 文本节点；分页和分栏标记不能变成段内换行。
pub(super) fn add_text(n: Node<'_, '_>, table: bool, out: &mut String) {
    match n.name() {
        "t" => out.push_str(n.text().unwrap_or_default()),
        "sym" => {
            if let Ok(code) = u32::from_str_radix(n.attr_s("char").trim(), 16) {
                let font = n.attr_s("font");
                if let Some(c) = if table {
                    table_symbol(font, code)
                } else {
                    office_symbol(font, code, false)
                } {
                    out.push(c)
                }
            }
        }
        "noBreakHyphen" => out.push('-'),
        "br" if matches!(n.attr("type"), None | Some("textWrapping")) => out.push('\n'),
        "cr" => out.push('\n'),
        "tab" | "ptab" => out.push('\t'),
        _ => (),
    }
}
/// 按文档顺序展开透明容器，链接只接受直接包含的文本 run。
fn runs<'a, 'i>(p: Node<'a, 'i>) -> Vec<(Node<'a, 'i>, Option<Node<'a, 'i>>)> {
    let mut result = vec![];
    let mut work = vec![p];
    while let Some(n) = work.pop() {
        match n.name() {
            "r" => result.push((n, None)),
            "hyperlink" => result.extend(
                n.children()
                    .filter(|r| r.name() == "r")
                    .map(|r| (r, Some(n))),
            ),
            "p" | "sdtContent" | "bdo" | "customXml" | "dir" | "fldSimple" | "ins" | "moveTo"
            | "smartTag" => work.extend(n.children().rev().filter(Node::is_element)),
            "sdt" => work.extend(n.child("sdtContent")),
            _ => (),
        }
    }
    result
}
/// 提取无格式文字用于编号预扫描。
pub(super) fn raw(p: Node<'_, '_>) -> String {
    let mut out = String::new();
    for (r, _) in runs(p) {
        for c in r.children() {
            if c.name() == "ruby" {
                if let Some(b) = c.child("rubyBase") {
                    for node in b
                        .descendants()
                        .filter(|n| n.parent().is_some_and(|p| p.name() == "r"))
                    {
                        add_text(node, false, &mut out)
                    }
                }
            } else {
                add_text(c, false, &mut out)
            }
        }
    }
    out
}
/// 提取带引号的地址和书签，缺少目标时保留普通显示文字。
pub(super) fn field_url(instr: &str) -> Option<String> {
    static ADDR: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?i)\bHYPERLINK\s+"([^"]+)""#).unwrap());
    static LOCAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)\\l\s+"([^"]+)""#).unwrap());
    let address = ADDR.captures(instr);
    let local = LOCAL.captures(instr);
    let addr = address.as_ref().map_or("", |m| m[1].trim());
    let fragment = local.as_ref().map_or("", |m| m[1].trim());
    match (addr, fragment) {
        ("", "") => None,
        (s, "") => Some(s.into()),
        _ => Some(format!("{addr}#{fragment}")),
    }
}
/// 读取显式超链接目标，外部链接只在协议允许时保留。
pub(super) fn link(n: Node<'_, '_>, part: &Part) -> String {
    let addr = opc::relation_id(n)
        .and_then(|id| part.rel(id))
        .map_or("", |r| r.target.as_str());
    let fragment = n.attr_s("anchor");
    match (addr, fragment) {
        ("", "") => ".".into(),
        (s, "") => s.to_owned(),
        _ => format!("{addr}#{fragment}"),
    }
}
/// 提取复杂域中嵌套或分片存储的书签地址。
fn field_anchors(p: Node<'_, '_>) -> Vec<String> {
    let mut stack: Vec<Option<String>> = vec![];
    let mut targets = vec![];
    let mut collect = |s: &str| {
        if let Some(url) = field_url(s)
            && let Some(name) = url.strip_prefix('#')
        {
            targets.push(name.to_owned())
        }
    };
    for n in p.descendants() {
        match n.name() {
            "fldChar" => match n.attr_s("fldCharType") {
                "begin" => stack.push(Some(String::new())),
                "separate" => {
                    if let Some(ins) = stack.last_mut().and_then(Option::take) {
                        collect(&ins)
                    }
                }
                "end" => {
                    if let Some(Some(ins)) = stack.pop() {
                        collect(&ins)
                    }
                }
                _ => (),
            },
            "instrText" => {
                if let Some(s) = n.text() {
                    if let Some(Some(ins)) = stack.last_mut() {
                        ins.push_str(s)
                    } else {
                        collect(s)
                    }
                }
            }
            _ => (),
        }
    }
    for ins in stack.into_iter().flatten() {
        collect(&ins)
    }
    targets
}
/// 段落的所有书签名，略过编辑器自动写入的返回位置。
fn bookmarks<'a>(p: Node<'a, '_>) -> Vec<&'a str> {
    p.descendants()
        .filter(|n| n.name() == "bookmarkStart")
        .map(|n| n.attr_s("name").trim())
        .filter(|s| !s.is_empty() && !s.starts_with("_GoBack"))
        .collect()
}
#[derive(Default)]
pub(super) struct Anchors(HashMap<String, String>);
impl Anchors {
    /// 同段多个目录书签优先选择实际被链接引用的一个。
    pub fn read(body: Node<'_, '_>) -> Self {
        let mut referenced = HashSet::new();
        let mut lists = vec![];
        for p in body.descendants().filter(|p| p.name() == "p") {
            referenced.extend(
                p.descendants()
                    .filter(|v| v.name() == "hyperlink")
                    .map(|v| v.attr_s("anchor").trim())
                    .filter(|s| s.starts_with("_Toc"))
                    .map(str::to_owned),
            );
            referenced.extend(
                field_anchors(p)
                    .into_iter()
                    .filter(|s| s.starts_with("_Toc")),
            );
            let names = bookmarks(p)
                .into_iter()
                .filter(|s| s.starts_with("_Toc"))
                .collect::<Vec<_>>();
            if !names.is_empty() {
                lists.push(names)
            }
        }
        let mut out = Self::default();
        for list in lists {
            let main = list
                .iter()
                .copied()
                .find(|s| referenced.contains(*s))
                .unwrap_or(list[0]);
            for name in list {
                out.0.entry(name.into()).or_insert_with(|| main.into());
            }
        }
        out
    }
    /// 统一书签与目录两侧的目标名称。
    fn choose(&self, names: &[&str]) -> Option<String> {
        let s = names
            .iter()
            .find(|s| s.starts_with("_Toc"))
            .or_else(|| names.first())?;
        Some(self.0.get(*s).cloned().unwrap_or_else(|| s.to_string()))
    }
    /// 正文锚点来自段内声明的书签。
    pub fn bookmark(&self, p: Node<'_, '_>) -> Option<String> {
        self.choose(&bookmarks(p))
    }
    /// 目录锚点优先采用显式超链接，再使用复杂域结果。
    pub fn target(&self, p: Node<'_, '_>) -> Option<String> {
        let anchors = p
            .descendants()
            .filter(|n| n.name() == "hyperlink")
            .map(|n| n.attr_s("anchor").trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        self.choose(&anchors).or_else(|| {
            self.choose(
                &field_anchors(p)
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
            )
        })
    }
}
#[derive(Default)]
struct Frame {
    instr: String,
    show: bool,
    items: Vec<Segment>,
}
/// 结束最近的复杂域。内部已有的链接优先级高于外层域。
fn close(stack: &mut Vec<Frame>, out: &mut Vec<Segment>, toc: bool) {
    let Some(mut frame) = stack.pop() else { return };
    if let Some(target) = field_url(&frame.instr).filter(|url| !toc || !url.starts_with('#')) {
        for p in &mut frame.items {
            p.link.get_or_insert_with(|| target.clone());
        }
    }
    if let Some(f) = stack.last_mut().filter(|v| v.show) {
        f.items.extend(frame.items)
    } else {
        out.extend(frame.items)
    }
}
/// 合并相邻样式，纯空格在可见修饰边界上单独保留。
fn grouped(parts: Vec<Segment>) -> Vec<Segment> {
    let mut out: Vec<Segment> = vec![];
    let mut group = Segment::default();
    // 原版的首组尚无格式。首个普通文字 run 也会结束此前的无样式空白组。
    let mut has_format = false;
    for mut p in parts {
        let blank = p.text.trim().is_empty();
        let visible = rich::visible(&p.styles);
        let old = rich::visible(&group.styles);
        if ((!has_format || p.styles != group.styles)
            && (!blank || visible || !p.text.is_empty() && !group.text.is_empty() && old))
            || p.link.is_some()
        {
            if !group.text.is_empty() && (!group.text.trim().is_empty() || old || visible) {
                out.push(Segment::new(
                    std::mem::take(&mut group.text),
                    group.styles.clone(),
                    None,
                ))
            }
            group.text.clear();
            if p.link.is_some() {
                if let Some(last) = out
                    .last_mut()
                    .filter(|l| l.link == p.link && l.styles == p.styles)
                {
                    last.text.push_str(&p.text)
                } else {
                    out.push(p)
                }
                continue;
            }
            group.styles = std::mem::take(&mut p.styles);
            has_format = true;
        }
        group.text.push_str(&p.text)
    }
    if !group.text.is_empty() && (!group.text.trim().is_empty() || rich::visible(&group.styles)) {
        out.push(group)
    }
    boundaries(out)
}
/// 把链接首尾的空白移到链接外，不删除相邻正文之间的间隔。
fn boundaries(mut parts: Vec<Segment>) -> Vec<Segment> {
    let mut out = vec![];
    let mut i = 0;
    while i < parts.len() {
        let mut j = i + 1;
        if parts[i].link.is_none() {
            out.push(std::mem::take(&mut parts[i]));
            i = j;
            continue;
        }
        while j < parts.len() && parts[j].link == parts[i].link {
            j += 1
        }
        let end = j - 1;
        let single_blank = i == end && parts[i].text.trim().is_empty();
        let left = if single_blank {
            0
        } else {
            parts[i].text.len() - parts[i].text.trim_start().len()
        };
        let leading = parts[i].text.drain(..left).collect::<String>();
        if !leading.is_empty() && !out.is_empty() {
            out.push(Segment::new(leading, parts[i].styles.clone(), None))
        }
        let right = parts[end].text.trim_end().len();
        let trailing = parts[end].text.split_off(right);
        let style = parts[end].styles.clone();
        for part in &mut parts[i..j] {
            if !part.text.is_empty() {
                out.push(std::mem::take(part))
            }
        }
        if !trailing.is_empty() && j < parts.len() {
            out.push(Segment::new(trailing, style, None))
        }
        i = j
    }
    out
}
struct Piece {
    segment: Segment,
    words: bool,
    inside_link: bool,
    hidden: bool,
}
/// 普通 run 中的拼音指南只保留原文，脚注或批注临时从链接和文字样式中独立出来。
fn split_run(
    state: &State<'_, '_>,
    r: Node<'_, '_>,
    p: &Paragraph,
    part: &Part,
    target: Option<&str>,
    out: &mut Vec<Piece>,
    depth: usize,
) {
    if depth >= 128 {
        return;
    }
    let (styles, words) = state.styles.run(r, p);
    let hidden = r
        .child("rPr")
        .is_some_and(|pr| pr.child("vanish").is_some() || pr.child("webHidden").is_some());
    let mut text = String::new();
    let flush = |text: &mut String, out: &mut Vec<Piece>| {
        if !text.is_empty() {
            let mut segment = Segment::new(std::mem::take(text), styles.clone(), None);
            segment.link = target
                .filter(|s| p.toc.is_none() || !s.starts_with('#'))
                .map(str::to_owned);
            out.push(Piece {
                segment,
                words,
                inside_link: target.is_some(),
                hidden,
            })
        }
    };
    for c in r.children() {
        if c.name() == "ruby" {
            flush(&mut text, out);
            if let Some(b) = c.child("rubyBase") {
                for sub in b.children().filter(|n| n.name() == "r") {
                    split_run(state, sub, p, part, target, out, depth + 1)
                }
            }
        } else if let Some(m) = state.marker(c, part) {
            flush(&mut text, out);
            out.push(Piece {
                segment: Segment::new(m.label.clone(), vec![S::Superscript], Some(&m.url)),
                words: false,
                inside_link: true,
                hidden: false,
            });
        } else {
            add_text(c, false, &mut text)
        }
    }
    flush(&mut text, out)
}
/// 找到同一无链接区间内相邻的有效样式，避免长空格序列重复扫描。
fn preserve_blank(items: &[Piece]) -> Vec<bool> {
    let mut preserve = vec![false; items.len()];
    for rev in [false, true] {
        let mut previous = None;
        for j in 0..items.len() {
            let i = if rev { items.len() - j - 1 } else { j };
            let v = &items[i];
            if v.inside_link {
                preserve[i] = true;
                previous = None
            } else if !v.segment.text.trim().is_empty() {
                if !v.hidden {
                    previous = Some(&v.segment.styles)
                }
            } else {
                preserve[i] |= previous == Some(&v.segment.styles)
            }
        }
    }
    preserve
}
/// 段落可见文字与格式分别构造，公式位置在两者一致时才能安全回填。
pub(super) fn read(
    state: &State<'_, '_>,
    p: Node<'_, '_>,
    style: &Paragraph,
    part: &Part,
) -> (String, Vec<Segment>) {
    let mut raw = String::new();
    let mut result = vec![];
    let mut stack: Vec<Frame> = vec![];
    let mut pieces = vec![];
    let mut events = vec![];
    for (r, link_node) in runs(p) {
        let target = link_node.map(|n| link(n, part));
        if target.is_none() && (r.child("fldChar").is_some() || r.child("instrText").is_some()) {
            events.push((pieces.len(), r));
        }
        split_run(state, r, style, part, target.as_deref(), &mut pieces, 0);
    }
    let preserve = preserve_blank(&pieces);
    let mut events = events.into_iter().peekable();
    for (i, mut piece) in pieces.into_iter().enumerate() {
        while let Some((_, r)) = events.next_if(|(pos, _)| *pos == i) {
            if let Some(c) = r.child("fldChar") {
                match c.attr_s("fldCharType") {
                    "begin" => stack.push(Frame::default()),
                    "separate" => {
                        if let Some(f) = stack.last_mut() {
                            f.show = true
                        }
                    }
                    "end" => close(&mut stack, &mut result, style.toc.is_some()),
                    _ => (),
                }
            } else if let Some(f) = stack.last_mut().filter(|f| !f.show) {
                f.instr.push_str(
                    r.child("instrText")
                        .and_then(|v| v.text())
                        .unwrap_or_default(),
                )
            }
        }
        raw.push_str(&piece.segment.text);
        if piece.inside_link && piece.hidden {
            continue;
        }
        piece.segment.normalize_blank(piece.words, preserve[i]);
        if let Some(f) = stack.last_mut().filter(|f| f.show) {
            f.items.push(piece.segment)
        } else if stack.is_empty() || piece.inside_link {
            result.push(piece.segment)
        }
    }
    while !stack.is_empty() {
        close(&mut stack, &mut result, style.toc.is_some())
    }
    (raw, grouped(result))
}
