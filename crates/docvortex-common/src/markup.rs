//! 用 html5ever 解析 HTML，转成可移动的节点树，供表格、行内语义和导出共享。
//! 节点编号在移动后仍然有效。遍历与序列化使用显式栈，避免深层标记耗尽调用栈。
use crate::{assets::escape_html, unicode::is_space};
use ego_tree::iter::Edge;
use html5ever::{
    TokenizerResult,
    tokenizer::{
        BufferQueue, StartTag, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
    },
    tree_builder::{TreeBuilder, TreeBuilderOpts, TreeSink},
};
use scraper::{Html, HtmlTreeSink, Node};
use std::cell::Cell;
use std::{
    collections::BTreeMap,
    ops::{Index, IndexMut},
};

pub type NodeId = usize;
pub const ROOT: NodeId = 0;

#[derive(Clone, Debug, Default)]
pub struct MarkupNode {
    pub name: String,
    pub value: String,
    pub attrs: BTreeMap<String, String>,
    pub children: Vec<NodeId>,
    pub parent: Option<NodeId>,
}
impl MarkupNode {
    /// 按小写 HTML 属性名读取可选值。
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.get(key).map(String::as_str)
    }
    /// 按 HTML 空白切分类名，避免子串误判。
    pub fn has_class(&self, name: &str) -> bool {
        self.attr("class")
            .is_some_and(|s| s.split_ascii_whitespace().any(|c| c == name))
    }
    /// 区分文本、注释、根和普通元素。
    pub fn is_element(&self) -> bool {
        !self.name.starts_with('#')
    }
    /// 显式 HTML 解析器将 image 也视为空元素。保留已有子节点的 XML 元素以免丢失内容。
    pub fn is_void(&self) -> bool {
        (self.name == "image" && self.children.is_empty())
            || matches!(
                self.name.as_str(),
                "area"
                    | "base"
                    | "basefont"
                    | "bgsound"
                    | "br"
                    | "col"
                    | "command"
                    | "embed"
                    | "frame"
                    | "hr"
                    | "img"
                    | "input"
                    | "keygen"
                    | "link"
                    | "menuitem"
                    | "meta"
                    | "param"
                    | "source"
                    | "track"
                    | "wbr"
            )
    }
}
#[derive(Clone, Debug)]
pub struct Markup {
    nodes: Vec<MarkupNode>,
}
impl Index<NodeId> for Markup {
    type Output = MarkupNode;
    /// 通过当前文档的稳定编号读取节点。
    fn index(&self, id: NodeId) -> &Self::Output {
        &self.nodes[id]
    }
}
impl IndexMut<NodeId> for Markup {
    /// 访问现有节点的属性和文本。
    fn index_mut(&mut self, id: NodeId) -> &mut Self::Output {
        &mut self.nodes[id]
    }
}

/// 仍由 html5ever 负责词法和建树。对齐固定版对空字符、晚到的根属性和无文档内容的处理。
struct DocumentTokens {
    tree: TreeBuilder<ego_tree::NodeId, HtmlTreeSink>,
    rooted: Cell<bool>,
}

impl TokenSink for DocumentTokens {
    type Handle = ego_tree::NodeId;

    /// 首个正文或元素已经创建根时，后来的 html 标签不可为根补入语言等属性。
    fn process_token(&self, mut token: Token, line: u64) -> TokenSinkResult<Self::Handle> {
        let end = matches!(token, Token::EOFToken);
        match &mut token {
            Token::NullCharacterToken => token = Token::CharacterTokens("\u{fffd}".into()),
            Token::TagToken(tag)
                if tag.kind == StartTag && tag.name.as_ref() == "html" && self.rooted.get() =>
            {
                tag.attrs.clear()
            }
            _ => (),
        }
        let result = self.tree.process_token(token, line);
        // 文档根由建树器决定。忽略 EOF 为空输入兜底的合成根，前导注释不算正文。
        if !end && !self.rooted.get() {
            let tree = self.tree.sink.0.borrow();
            self.rooted.set(
                tree.tree
                    .root()
                    .last_child()
                    .is_some_and(|n| n.value().is_element()),
            );
        }
        result
    }

    /// 让建树器清理开放元素。
    fn end(&self) {
        self.tree.end()
    }

    /// 外来命名空间及 CDATA 继续使用建树器的原始判定。
    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.tree
            .adjusted_current_node_present_but_not_in_html_namespace()
    }
}

impl Markup {
    /// 转换已由标准 HTML5 解析器配对的标签，去掉片段解析器隐式加入的容器。
    pub fn parse_fragment(source: &str) -> Self {
        Self::from_html(source, Html::parse_fragment(source), false)
    }
    /// 以禁用脚本的 HTML5 文档模式解析，保留 head、body、空白及外来标签命名空间。
    pub fn parse_document(source: &str) -> Self {
        let options = TreeBuilderOpts {
            scripting_enabled: false,
            ..Default::default()
        };
        let tokens = DocumentTokens {
            tree: TreeBuilder::new(HtmlTreeSink::new(Html::new_document()), options),
            rooted: Cell::new(false),
        };
        // 文档字符集解码已经处理过字节序标记，后续的 U+FEFF 是正文。
        let tokenizer = Tokenizer::new(
            tokens,
            TokenizerOpts {
                discard_bom: false,
                ..Default::default()
            },
        );
        let input = BufferQueue::default();
        input.push_back(source.into());
        while !matches!(tokenizer.feed(&input), TokenizerResult::Done) {}
        tokenizer.end();
        if !tokenizer.sink.rooted.get() && !source.trim_ascii().is_empty() {
            return Self::empty();
        }
        Self::from_html(source, tokenizer.sink.tree.sink.finish(), true)
    }
    /// 文档与片段共享树转换。片段保留原渲染协议的空白规整规则。
    fn from_html(source: &str, parsed: Html, document: bool) -> Self {
        let mut doc = Self {
            nodes: vec![MarkupNode {
                name: "#root".into(),
                ..Default::default()
            }],
        };
        let mut parents = vec![ROOT];
        let mut preserve = 0usize;
        let contains = |name: &str| {
            source
                .as_bytes()
                .windows(name.len())
                .any(|s| s.eq_ignore_ascii_case(name.as_bytes()))
        };
        let keep_body = contains("<tbody");
        let keep_cols = contains("<colgroup");
        let root = parsed.root_element();
        for edge in root.traverse() {
            match edge {
                Edge::Open(n) => {
                    let parent = *parents.last().unwrap();
                    let mut node = MarkupNode::default();
                    match n.value() {
                        Node::Element(tag) => {
                            let name = tag.name();
                            if !document && n.id() == root.id()
                                || !keep_body && name == "tbody"
                                || !keep_cols && name == "colgroup"
                            {
                                parents.push(parent);
                                continue;
                            }
                            if matches!(name, "pre" | "textarea") {
                                preserve += 1
                            }
                            node.name = name.to_ascii_lowercase();
                            for (k, v) in tag.attrs.iter() {
                                let local = k.local.as_ref();
                                let key = if document && let Some(prefix) = &k.prefix {
                                    format!("{prefix}:{local}")
                                } else {
                                    local.to_string()
                                };
                                let k = key.as_str();
                                let value = if !document
                                    && matches!(
                                        k,
                                        "class"
                                            | "rel"
                                            | "headers"
                                            | "accesskey"
                                            | "accept-charset"
                                    ) {
                                    v.split_whitespace().collect::<Vec<_>>().join(" ")
                                } else {
                                    v.to_string()
                                };
                                node.attrs.insert(k.to_ascii_lowercase(), value);
                            }
                        }
                        Node::Text(s) => {
                            node.name = "#text".into();
                            node.value = if !document
                                && preserve == 0
                                && s.bytes().all(|b| b.is_ascii_whitespace())
                            {
                                if s.contains('\n') {
                                    "\n".into()
                                } else {
                                    " ".into()
                                }
                            } else {
                                s.to_string()
                            };
                        }
                        Node::Comment(s) => {
                            node.name = "#comment".into();
                            node.value = s.to_string()
                        }
                        _ => {
                            parents.push(parent);
                            continue;
                        }
                    }
                    let id = doc.append(parent, node);
                    parents.push(id);
                }
                Edge::Close(n) => {
                    if n.value()
                        .as_element()
                        .is_some_and(|e| matches!(e.name(), "pre" | "textarea"))
                    {
                        preserve -= 1
                    }
                    parents.pop();
                }
            }
        }
        doc
    }
    /// 追加新的独立节点并建立双向关系。
    fn append(&mut self, parent: NodeId, mut node: MarkupNode) -> NodeId {
        let id = self.nodes.len();
        node.parent = Some(parent);
        self.nodes.push(node);
        self[parent].children.push(id);
        id
    }
    /// 追加字面文本，输出时由统一序列化器转义。
    pub fn append_text(&mut self, parent: NodeId, text: impl Into<String>) -> NodeId {
        self.append(
            parent,
            MarkupNode {
                name: "#text".into(),
                value: text.into(),
                ..Default::default()
            },
        )
    }
    /// 在两棵树间独立复制一棵子树，重新生成节点编号。
    pub fn import(&mut self, parent: NodeId, other: &Self, id: NodeId) -> NodeId {
        let mut pending = vec![(parent, id)];
        let root = self.nodes.len();
        while let Some((target, source)) = pending.pop() {
            let src = &other[source];
            let copied = self.append(
                target,
                MarkupNode {
                    name: src.name.clone(),
                    attrs: src.attrs.clone(),
                    value: src.value.clone(),
                    ..Default::default()
                },
            );
            pending.extend(src.children.iter().rev().map(|&c| (copied, c)))
        }
        root
    }
    /// 解除节点与原容器的关系，保留子树以便重新定位。
    pub fn detach(&mut self, id: NodeId) {
        if let Some(p) = self[id].parent.take() {
            self[p].children.retain(|&v| v != id)
        }
    }
    /// 把节点移至指定兄弟之前或父节点末尾，拒绝形成环。
    pub fn relocate(&mut self, id: NodeId, parent: NodeId, before: Option<NodeId>) -> bool {
        if id == ROOT
            || id == parent
            || self.ancestors(parent).any(|p| p == id)
            || before == Some(id)
        {
            return false;
        }
        if let Some(b) = before
            && self[b].parent != Some(parent)
        {
            return false;
        }
        self.detach(id);
        let pos = before
            .and_then(|b| self[parent].children.iter().position(|&i| i == b))
            .unwrap_or(self[parent].children.len());
        self[parent].children.insert(pos, id);
        self[id].parent = Some(parent);
        true
    }
    /// 按文档阅读顺序遍历所有后代，不包含起始节点。
    pub fn descendants(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        let mut stack = self[id].children.iter().rev().copied().collect::<Vec<_>>();
        std::iter::from_fn(move || {
            let next = stack.pop()?;
            stack.extend(self[next].children.iter().rev().copied());
            Some(next)
        })
    }
    /// 从直接父节点开始沿作用域向上查找。
    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self[id].parent, |&p| self[p].parent)
    }
    /// 查找第一个同名后代。
    pub fn find(&self, id: NodeId, name: &str) -> Option<NodeId> {
        self.descendants(id).find(|&n| self[n].name == name)
    }
    /// 汇集可见文本，按需要逐节点修剪或插入分隔符。
    pub fn text(&self, id: NodeId, sep: &str, strip: bool) -> String {
        let mut out = String::new();
        let mut stack = self[id].children.iter().rev().copied().collect::<Vec<_>>();
        while let Some(i) = stack.pop() {
            let node = &self[i];
            match node.name.as_str() {
                "#text" => {
                    let s = if strip {
                        node.value.trim_matches(is_space)
                    } else {
                        &node.value
                    };
                    if s.is_empty() {
                        continue;
                    }
                    if !out.is_empty() {
                        out.push_str(sep)
                    }
                    out.push_str(s)
                }
                "script" | "style" | "template" => {}
                _ => stack.extend(node.children.iter().rev().copied()),
            }
        }
        out
    }
    /// 以确定的属性顺序、最小实体转义和自闭合空元素序列化。
    pub fn html(&self, id: NodeId) -> String {
        let mut out = String::new();
        let mut stack = vec![(id, false)];
        while let Some((i, close)) = stack.pop() {
            let node = &self[i];
            let name = node.name.as_str();
            if close {
                out.push_str("</");
                out.push_str(name);
                out.push('>');
                continue;
            }
            match name {
                "#root" => {}
                "#text" => {
                    if node
                        .parent
                        .is_some_and(|p| matches!(self[p].name.as_str(), "script" | "style"))
                    {
                        out.push_str(&node.value)
                    } else {
                        out.push_str(&escape_html(&node.value, false))
                    }
                }
                "#doctype" => {
                    out.push_str("<!DOCTYPE ");
                    out.push_str(&node.value);
                    out.push_str(">\n")
                }
                "#comment" => {
                    out.push_str("<!--");
                    out.push_str(&node.value);
                    out.push_str("-->")
                }
                _ => {
                    out.push('<');
                    out.push_str(name);
                    for (k, v) in &node.attrs {
                        out.push(' ');
                        out.push_str(k);
                        out.push('=');
                        let q = if v.contains('"') && !v.contains('\'') {
                            '\''
                        } else {
                            '"'
                        };
                        out.push(q);
                        let s = escape_html(v, false);
                        if q == '"' && v.contains('"') {
                            out.push_str(&s.replace('"', "&quot;"))
                        } else {
                            out.push_str(&s)
                        }
                        out.push(q);
                    }
                    if node.is_void() {
                        out.push_str("/>");
                        continue;
                    }
                    out.push('>');
                    stack.push((i, true));
                }
            }
            stack.extend(node.children.iter().rev().map(|&j| (j, false)))
        }
        out
    }
    /// 仅输出当前容器的全部子节点。
    pub fn inner_html(&self, id: NodeId) -> String {
        self[id].children.iter().map(|&i| self.html(i)).collect()
    }
}
mod explicit;

impl Markup {
    /// 新建普通子元素，返回稳定的节点编号。
    pub fn append_element(&mut self, parent: NodeId, name: impl Into<String>) -> NodeId {
        self.append(
            parent,
            MarkupNode {
                name: name.into(),
                ..Default::default()
            },
        )
    }
    /// 用纯文本替换节点中的所有后代，原节点的属性与位置不变。
    pub fn set_text(&mut self, id: NodeId, text: impl Into<String>) {
        for child in std::mem::take(&mut self[id].children) {
            self[child].parent = None
        }
        self.append_text(id, text);
    }
    /// 将指定位置的子节点包裹在新元素中，其他兄弟位置保持不变。
    pub fn wrap_at(&mut self, parent: NodeId, pos: usize, name: &str) -> NodeId {
        let id = self[parent].children[pos];
        let wrapper = self.nodes.len();
        self.nodes.push(MarkupNode {
            name: name.to_owned(),
            parent: Some(parent),
            children: vec![id],
            ..Default::default()
        });
        self[parent].children[pos] = wrapper;
        self[id].parent = Some(wrapper);
        wrapper
    }
    /// 去除当前容器，将其全部子节点按原顺序提升至父容器。
    pub fn unwrap_element(&mut self, id: NodeId) {
        let Some(parent) = self[id].parent.take() else {
            return;
        };
        let children = std::mem::take(&mut self[id].children);
        for &child in &children {
            self[child].parent = Some(parent)
        }
        let pos = self[parent]
            .children
            .iter()
            .position(|&child| child == id)
            .unwrap();
        self[parent].children.splice(pos..=pos, children);
    }
    /// 删除匹配的子树并拼接相邻文本，尾随正文先回到原来的位置，再交给段落规则处理空白。
    pub fn prune(&mut self, mut remove: impl FnMut(&MarkupNode) -> bool) {
        let mut pending = vec![ROOT];
        while let Some(parent) = pending.pop() {
            let mut children = std::mem::take(&mut self[parent].children);
            let mut left: Option<NodeId> = None;
            children.retain(|&n| {
                if remove(&self[n]) {
                    self[n].parent = None;
                    false
                } else {
                    if self[n].name == "#text"
                        && let Some(previous) = left
                    {
                        let tail = std::mem::take(&mut self[n].value);
                        self[previous].value.push_str(&tail);
                        self[n].parent = None;
                        return false;
                    }
                    left = (self[n].name == "#text").then_some(n);
                    if !self[n].children.is_empty() {
                        pending.push(n)
                    }
                    true
                }
            });
            self[parent].children = children;
        }
    }
}

impl Markup {
    /// 建立只含虚拟根的树，适用于 XML 和重新投影的子文档。
    pub fn empty() -> Self {
        Self {
            nodes: vec![MarkupNode {
                name: "#root".into(),
                ..Default::default()
            }],
        }
    }
    /// 取全部文本节点，包括脚本、样式和模板内部的字面值。
    pub fn raw_text(&self, id: NodeId) -> String {
        self.descendants(id)
            .filter(|&n| self[n].name == "#text")
            .map(|n| self[n].value.as_str())
            .collect()
    }
    /// 在固定节点编号空间中保存稠密的逐元素属性。
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
    /// 沿树前序枚举所有元素，包含起始元素。
    pub fn elements(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::once(id)
            .chain(self.descendants(id))
            .filter(|&n| self[n].is_element())
    }
    /// 取得直接子元素，跳过文本和注释。
    pub fn child_elements(&self, id: NodeId) -> impl DoubleEndedIterator<Item = NodeId> + '_ {
        self[id]
            .children
            .iter()
            .copied()
            .filter(|&n| self[n].is_element())
    }
    /// 删除子树而保留元素本身的属性和顺序。
    pub fn clear_children(&mut self, id: NodeId) {
        for child in std::mem::take(&mut self[id].children) {
            self[child].parent = None
        }
    }
}
