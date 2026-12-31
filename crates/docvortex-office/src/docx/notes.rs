//! Word 脚注、批注及其回复。只对主部件可见的第一个引用赋值。
use super::*;
use indexmap::IndexMap;
/// 删除、移出、文本框和隐藏内容不参与引用计数。
fn visible(run: Node<'_, '_>) -> bool {
    !run.ancestors().any(|a| {
        matches!(a.name(), "del" | "moveFrom" | "txbxContent")
            || (a.name() == "tr" && a.path(&["trPr", "del"]).is_some())
    }) && !run.child("rPr").is_some_and(|v| {
        v.children()
            .any(|c| matches!(c.name(), "webHidden" | "vanish") && styles::enabled(c))
    })
}
/// 读取可见批注文本，最后一个段落标识用于匹配回复。
fn body(n: Node<'_, '_>) -> (String, String) {
    let mut lines = vec![];
    let mut para = String::new();
    for p in n.descendants().filter(|p| p.name() == "p") {
        para = p.attr_s("paraId").to_uppercase();
        let mut line = String::new();
        for r in p.descendants().filter(|r| r.name() == "r" && visible(*r)) {
            for c in r.children() {
                fields::add_text(c, false, &mut line)
            }
        }
        if !line.trim().is_empty() {
            lines.push(line.trim().to_owned())
        }
    }
    (lines.join("\n"), para)
}
/// 先保留原始书签，再解析脚注与批注，只在唯一的段落关系上合并回复。
pub(super) fn read(
    root: Node<'_, '_>,
    part: &Part,
    pkg: &Package<'_>,
) -> (Notes, HashMap<NodeId, Marker>) {
    let mut notes = Notes::default();
    let mut markers = HashMap::new();
    let mut footnotes = HashMap::new();
    let mut comments = IndexMap::new();
    let mut owners = HashMap::new();
    let feet = part.related(pkg, "footnotes").unwrap_or_default();
    if let Ok(doc) = opc::parse(&feet) {
        for n in doc
            .root_element()
            .children()
            .filter(|v| v.name() == "footnote" && matches!(v.attr("type"), None | Some("normal")))
        {
            if let Some(id) = n.number::<i64>("id")
                && !footnotes.contains_key(&id)
            {
                let text = body(n).0;
                if !text.is_empty() {
                    footnotes.insert(id, text);
                }
            }
        }
    }
    let xml = part.related(pkg, "comments").unwrap_or_default();
    if let Ok(doc) = opc::parse(&xml) {
        for n in doc
            .root_element()
            .children()
            .filter(|v| v.name() == "comment")
        {
            let Some(id) = n.number::<i64>("id") else {
                continue;
            };
            if comments.contains_key(&id) {
                continue;
            }
            let (text, para) = body(n);
            if !para.is_empty() {
                owners
                    .entry(para.clone())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(id));
            }
            comments.insert(
                id,
                Comment {
                    author: n.attr_s("author").trim().into(),
                    text,
                    parent: None,
                },
            );
        }
    }
    if footnotes.is_empty() && comments.is_empty() {
        return (notes, markers);
    }
    let extra = part.related(pkg, "commentsExtended").unwrap_or_default();
    if let Ok(doc) = opc::parse(&extra) {
        for n in doc.descendants().filter(|v| v.name() == "commentEx") {
            if let Some(Some(id)) = owners.get(&n.attr_s("paraId").to_uppercase()) {
                comments[id].parent = owners
                    .get(&n.attr_s("paraIdParent").to_uppercase())
                    .copied()
                    .flatten();
            }
        }
    }
    let mut seen = IndexMap::new();
    let mut hidden = HashSet::new();
    for n in root.descendants() {
        match n.name() {
            "bookmarkStart" => notes.reserve(n.attr_s("name")),
            "hyperlink" => notes.reserve(n.attr_s("anchor")),
            "footnoteReference" | "commentReference" => {
                let Some(id) = n.number::<i64>("id") else {
                    continue;
                };
                let Some(r) = n.parent().filter(|r| r.name() == "r") else {
                    continue;
                };
                let comment = n.name() == "commentReference";
                if visible(r) {
                    seen.entry((comment, id)).or_insert(n.id());
                } else if comment {
                    hidden.insert(id);
                }
            }
            _ => (),
        }
    }
    for id in hidden {
        if !seen.contains_key(&(true, id))
            && let Some(c) = comments.get_mut(&id)
        {
            c.text.clear()
        }
    }
    notes.load(comments);
    for ((comment, id), pos) in seen {
        let marker = if comment {
            notes.reference(id)
        } else {
            footnotes.remove(&id).map(|s| notes.footnote(s))
        };
        if let Some(m) = marker {
            markers.insert(pos, m);
        }
    }
    (notes, markers)
}
