//! HTML、网页归档和 EPUB 的静态标记语义。
pub(crate) use docvortex_common::markup::{Markup, MarkupNode, NodeId, ROOT};

/// 展开命名空间的 XML 标识符，区别于 HTML 字面属性 xml:id。
pub(crate) const XML_ID: &str = "{http://www.w3.org/XML/1998/namespace}id";

/// 兼容 HTML 中的前缀标签及 XML 本地名。
pub fn name(node: &MarkupNode) -> &str {
    node.name.rsplit(':').next().unwrap_or("")
}
/// 在声明存在且裁剪后非空时才作为候选值。
pub fn attr<'a>(node: &'a MarkupNode, k: &str) -> Option<&'a str> {
    node.attr(k).map(str::trim).filter(|v| !v.is_empty())
}
/// 按原来顺序折叠连续空白。
pub fn collapsed(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
mod styles;
pub use styles::{Style, Stylesheet, TextStyle};
mod anchors;
pub mod formula;
pub use anchors::{Anchors, canonical, element_id, inherited, note_semantic};
use docvortex_common::assets::unescape_html;

/// 项目支持的 HTML 块级节点集合。
pub fn block_tag(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "dd"
            | "details"
            | "div"
            | "dl"
            | "dt"
            | "figcaption"
            | "figure"
            | "footer"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "header"
            | "hr"
            | "main"
            | "math"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "section"
            | "summary"
            | "svg"
            | "table"
            | "ul"
    )
}
/// 不执行或导入交互元素的内容。
pub fn skipped(tag: &str) -> bool {
    matches!(
        tag,
        "audio"
            | "button"
            | "canvas"
            | "embed"
            | "form"
            | "head"
            | "iframe"
            | "input"
            | "noscript"
            | "object"
            | "script"
            | "select"
            | "style"
            | "template"
            | "textarea"
            | "video"
    )
}
/// XHTML 的普通空白只包括制表、回车、换行、换页和半角空格。
pub fn clean(s: &str) -> std::borrow::Cow<'_, str> {
    static BLANKS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"[\t\r\n\x0c ]+").unwrap());
    BLANKS.replace_all(s, " ")
}
/// 忽略不可见文字，同时允许后代显式恢复 visibility。
pub fn visible(tree: &Markup, id: NodeId, css: &Stylesheet, style: Style) -> String {
    let mut stack = vec![(id, style)];
    let mut out = String::new();
    while let Some((i, s)) = stack.pop() {
        let n = &tree[i];
        if n.name == "#text" {
            if !s.visibility_hidden {
                out.push_str(&n.value)
            }
            continue;
        }
        for &j in n.children.iter().rev() {
            let c = &tree[j];
            let sub = if c.is_element() { css.resolve(c, s) } else { s };
            if !sub.subtree_hidden {
                stack.push((j, sub))
            }
        }
    }
    out
}
/// 按可见纯文本规则展开实体，保留段内不换行空格。
pub fn plain(s: &str) -> String {
    clean(&unescape_html(s)).trim().to_owned()
}

#[derive(Debug, Clone)]
pub enum Image {
    Inline(String),
    Remote(String),
}
impl Image {
    /// 表格使用原始来源字符串，普通图片块使用互斥的协议字段。
    pub fn source(&self) -> &str {
        match self {
            Self::Inline(s) | Self::Remote(s) => s,
        }
    }
    /// 写入一个互斥字段，未声明的素材类型保持缺省。
    pub fn attach(self, block: &mut serde_json::Value) {
        match self {
            Self::Inline(value) => block["image_base64"] = value.into(),
            Self::Remote(value) => block["image_url"] = value.into(),
        }
    }
}
pub trait Resources {
    /// 解析受限资源；未找到的替代文本由调用处按具体块类型处理。
    fn image(&mut self, src: &str) -> docvortex_schema::Result<Option<Image>>;
    /// 解析外部引用或已有的内部目标，不直接访问链接。
    fn link(&mut self, href: &str) -> Option<String>;
    /// 正文节点和文档锚点共用同一棵树。
    fn anchors(&self) -> &Anchors;
    /// 目录表格从可见标题解析文本，电子书可从其他章节补充。
    fn label(&self, anchor: &str) -> Option<&str> {
        self.anchors().labels.get(anchor).map(String::as_str)
    }
}
mod projector;
pub use projector::Projector;
