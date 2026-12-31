//! DocVortex HTML v1，先完整校验所有节点归属，再解析链接和图像。
//! 非规范标记整体进入普通投影，避免仅恢复部分标记而漏掉编辑后添加的可见内容。
use super::*;
use docvortex_common::assets::escape_html;
use std::collections::{HashMap, HashSet};
mod lists;
mod visual;

type Targets = HashMap<String, HashSet<String>>;
#[derive(Default)]
enum Content {
    #[default]
    Ready,
    Rich(NodeId, usize),
    Inline(NodeId),
    Fragment(Markup, NodeId),
    Children(Vec<Item>),
}
struct Item {
    raw: Value,
    content: Content,
    marker: String,
    image: Option<NodeId>,
}
impl Item {
    /// 构造尚未访问资源的语义块计划。
    fn new(kind: &str, content: Content) -> Self {
        Self {
            raw: json!({"type":kind}),
            content,
            marker: String::new(),
            image: None,
        }
    }
    /// 从未编辑的完整结构中恢复块属性及内容。
    fn render(mut self, projector: &mut Projector<'_>) -> Result<Value> {
        let mut inline = match self.content {
            Content::Ready => None,
            Content::Rich(parent, start) => {
                self.raw["content"] = Value::String(visual::restore(projector, parent, start)?);
                None
            }
            Content::Inline(i) => Some(projector.project_inline(i)?),
            Content::Fragment(tree, i) => {
                Some(Projector::new(&tree, projector.css, projector.resources).project_inline(i)?)
            }
            Content::Children(items) => {
                let blocks = items
                    .into_iter()
                    .map(|item| item.render(projector))
                    .collect::<Result<Vec<_>>>()?;
                self.raw["content"] = Value::Array(blocks);
                None
            }
        };
        if let Some(ref mut values) = inline {
            if !self.marker.is_empty() {
                values.insert(
                    0,
                    json!({"type":"text","content":format!("{} ",self.marker)}),
                )
            }
            self.raw["content"] = Value::Array(std::mem::take(values));
        }
        if let Some(i) = self.image
            && let Some(image) = projector
                .resources
                .image(projector.tree[i].attr("src").unwrap_or(""))?
        {
            image.attach(&mut self.raw);
        }
        Ok(self.raw)
    }
}
/// 选择器只接受给定完整类集合，不要求属性原始顺序。
fn classes(n: &MarkupNode) -> HashSet<String> {
    n.attr("class")
        .unwrap_or("")
        .split_whitespace()
        .map(str::to_lowercase)
        .collect()
}
/// 只允许明确声明的标签及类名组合。
fn exact(n: &MarkupNode, tag: &str, keys: &[&str]) -> bool {
    if name(n) != tag {
        return false;
    }
    let c = classes(n);
    c.len() == keys.len() && keys.iter().all(|&k| c.contains(k))
}
/// 读取结构属性，空值与缺失等价。
fn field<'a>(n: &'a MarkupNode, k: &str) -> &'a str {
    n.attr(k).unwrap_or("").trim()
}
/// 页码和块号禁止符号、前导零和非十进制写法。
fn number(n: &MarkupNode, k: &str) -> Option<Option<u64>> {
    let Some(s) = n.attr(k) else {
        return Some(None);
    };
    let x = s.trim().parse::<u64>().ok()?;
    (s.trim() == x.to_string()).then_some(Some(x))
}
/// 父容器不得含协议以外的裸文字。
fn structural(tree: &Markup, id: NodeId) -> Option<()> {
    tree[id]
        .children
        .iter()
        .all(|&i| tree[i].name != "#text" || tree[i].value.trim().is_empty())
        .then_some(())
}
/// 限定必须由单个元素承载的协议字段。
fn only(tree: &Markup, id: NodeId) -> Option<NodeId> {
    let mut children = tree.child_elements(id);
    let child = children.next()?;
    children.next().is_none().then_some(child)
}
/// 验证公式的显示类型和协议归属。
fn math(tree: &Markup, i: NodeId, mode: &str) -> Option<String> {
    let n = &tree[i];
    if name(n) != "math"
        || field(n, "data-block-type") != "equation"
        || field(n, "data-formula-display") != mode
    {
        return None;
    }
    Some(formula::extract(tree, i)?.latex)
}
/// 行内区域不能夹带页面块；公式必须是规范的行内载体。
fn inline(tree: &Markup, i: NodeId) -> Option<()> {
    for j in tree.descendants(i).filter(|&j| tree[j].is_element()) {
        let n = &tree[j];
        let tag = name(n);
        if tag == "math" && field(n, "data-block-type") == "equation" {
            math(tree, j, "inline")?;
        } else if block_tag(tag) || matches!(tag, "image" | "img") {
            return None;
        }
    }
    Some(())
}
/// 标题级别与类型及目录要求必须一致。
fn level(n: &MarkupNode, kind: &str) -> Option<Option<i64>> {
    let v = n
        .attr("data-level")
        .map(|s| s.trim().parse::<i64>())
        .transpose()
        .ok()?;
    match (kind, v) {
        ("doc_title", Some(1)) | ("paragraph_title", Some(2..=6)) => Some(v),
        ("doc_title" | "paragraph_title", _) => None,
        (_, None) => Some(None),
        _ => None,
    }
}
/// 图形子项、标题等只在有效时记录非空锚点。
fn attach_anchor(n: &MarkupNode, item: &mut Item) {
    if let Some(a) = attr(n, "data-anchor") {
        item.raw["anchor"] = a.into()
    }
}
/// 统一登记原始锚点和 DOM id，重复身份按首次出现处理。
fn register(tree: &Markup, wrap: NodeId, root: NodeId, anchors: &mut Anchors, ids: &mut Targets) {
    let tag = field(&tree[wrap], "data-block-type");
    let mut set = |n: &MarkupNode, key: &MarkupNode| {
        if let Some(value) = attr(n, "data-anchor") {
            anchors
                .targets
                .entry(value.into())
                .or_insert_with(|| value.into());
            if let Some(id) = attr(key, "id") {
                anchors
                    .targets
                    .entry(id.into())
                    .or_insert_with(|| value.into());
                ids.entry(value.into()).or_default().insert(id.into());
            }
        }
    };
    if matches!(tag, "image" | "chart" | "table" | "code") {
        for i in tree.child_elements(root) {
            if matches!(
                field(&tree[i], "data-block-type").rsplit('_').next(),
                Some("caption" | "footnote")
            ) {
                set(&tree[i], &tree[i])
            }
        }
    } else if let Some(anchor) = attr(&tree[wrap], "data-anchor") {
        for i in tree.elements(root) {
            set(&tree[wrap], &tree[i])
        }
        if matches!(tag, "doc_title" | "paragraph_title") {
            anchors.headings.insert(root, anchor.into());
            anchors
                .labels
                .insert(anchor.into(), tree.text(root, " ", false).trim().into());
        } else if tag == "page_footnote" {
            anchors.notes.insert(root, anchor.into());
        }
    }
}
/// 检查顶层类型与元数据组合，先解析计划，后物化内容。
fn block(tree: &Markup, wrapper: NodeId, root: NodeId, targets: &Targets) -> Option<Vec<Item>> {
    let n = &tree[wrapper];
    let kind = field(n, "data-block-type");
    let sub = field(n, "data-block-sub-type");
    let lang = field(n, "data-guess-lang");
    let index = number(n, "data-block-index")?;
    let level = level(n, kind)?;
    if attr(n, "data-anchor").is_some()
        && !matches!(
            kind,
            "text" | "doc_title" | "paragraph_title" | "page_footnote"
        )
    {
        return None;
    }
    match kind {
        "code" if !(sub == "code" && !lang.is_empty() || sub == "algorithm" && lang.is_empty()) => {
            return None;
        }
        "code" => (),
        _ if !lang.is_empty() => return None,
        "list" if !matches!(sub, "" | "text" | "ref_text") => return None,
        "list" | "image" | "chart" => (),
        _ if !sub.is_empty() => return None,
        _ => (),
    }
    let r = &tree[root];
    let result = match kind {
        "code" | "image" | "chart" | "table" => {
            return visual::parse(tree, root, kind, sub, lang, index);
        }
        "list" => lists::list(tree, root, Some(sub))?,
        "index" => lists::index(tree, root, index, targets)?,
        "equation" => {
            let mut item = Item::new(kind, Content::Ready);
            if exact(r, "img", &["docvortex-equation-image"]) {
                item.raw["content"] = "".into();
                item.image = Some(root);
            } else {
                item.raw["content"] = math(tree, root, "block")?.into()
            }
            item
        }
        _ => {
            match (kind, name(r)) {
                ("text" | "ref_text", "p")
                | ("doc_title", "h1")
                | ("paragraph_title", "h2" | "h3" | "h4" | "h5" | "h6")
                | ("page_footnote" | "header" | "footer" | "page_number" | "aside_text", "div") => {
                }
                _ => return None,
            }
            inline(tree, root)?;
            let mut item = Item::new(kind, Content::Inline(root));
            if let Some(value) = level {
                item.raw["level"] = value.into()
            }
            attach_anchor(n, &mut item);
            item
        }
    };
    Some(vec![result])
}
/// 确认唯一的 v1 文档拥有全部正文，支持默认视图与分页视图。
fn plan(tree: &Markup, body: NodeId) -> Option<(Anchors, Vec<Item>)> {
    let mut roots = tree
        .elements(body)
        .filter(|&i| tree[i].attr("data-docvortex-html-version").is_some());
    let root = roots.next()?;
    if roots.next().is_some() || field(&tree[root], "data-docvortex-html-version") != "1" {
        return None;
    }
    let mode = field(&tree[root], "data-render-mode");
    if !matches!(mode, "default" | "full")
        || !exact(
            &tree[root],
            "article",
            &["docvortex-document", &format!("docvortex-document--{mode}")],
        )
    {
        return None;
    }
    let mut current = root;
    while current != body {
        let parent = tree[current].parent?;
        structural(tree, parent)?;
        if only(tree, parent)? != current {
            return None;
        }
        current = parent;
    }
    structural(tree, root)?;
    let mut wrappers = vec![];
    for child in tree.child_elements(root) {
        if mode == "default" {
            wrappers.push((child, None))
        } else if !exact(&tree[child], "hr", &["docvortex-page-break"]) {
            if !exact(&tree[child], "section", &["docvortex-page"]) {
                return None;
            }
            structural(tree, child)?;
            let page = number(&tree[child], "data-page-idx")??;
            wrappers.extend(tree.child_elements(child).map(|i| (i, Some(page))));
        }
    }
    if tree
        .descendants(root)
        .filter(|&i| formula::classes(&tree[i], &["docvortex-block"]))
        .count()
        != wrappers.len()
    {
        return None;
    }
    let mut anchors = Anchors::default();
    let mut targets = Targets::new();
    let mut elements = Vec::with_capacity(wrappers.len());
    for (w, page) in wrappers {
        if !exact(&tree[w], "div", &["docvortex-block"]) {
            return None;
        }
        structural(tree, w)?;
        let content = only(tree, w)?;
        let p = number(&tree[w], "data-page-idx")??;
        if page.is_some_and(|i| i != p) {
            return None;
        }
        register(tree, w, content, &mut anchors, &mut targets);
        elements.push((w, content));
    }
    let mut items = vec![];
    for (w, content) in elements {
        items.extend(block(tree, w, content, &targets)?)
    }
    Some((anchors, items))
}
/// 完整计划通过才解析资源；资源错误保持原异常，不重走有副作用的通用回退。
pub(super) fn decode(
    tree: &Markup,
    body: NodeId,
    resources: &mut resources::Context<'_>,
) -> Result<Option<Vec<Value>>> {
    let Some((anchors, items)) = plan(tree, body) else {
        return Ok(None);
    };
    resources.anchors = anchors;
    let css = Stylesheet::default();
    let mut projector = Projector::new(tree, &css, resources);
    projector.single_title = true;
    items
        .into_iter()
        .map(|item| item.render(&mut projector))
        .collect::<Result<_>>()
        .map(Some)
}
