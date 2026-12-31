//! 投影表格的允许标签、样式、尺寸与目录跳转。
use super::*;
use docvortex_common::assets::escape_html as escape;
use std::fmt::Write;

/// 上限内的正整数转换为没有前导零的形式。
fn bounded(s: &str) -> Option<u16> {
    let value = s.trim().trim_start_matches('0');
    if value.len() > 4 || !value.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    value.parse::<u16>().ok().filter(|n| (1..=1000).contains(n))
}
/// 固定的样式包裹顺序保持嵌套语义。
fn formatted(value: &str, style: TextStyle) -> String {
    let mut out = escape(&clean(value), false);
    if !out.is_empty() {
        for (enabled, tag) in style
            .0
            .into_iter()
            .zip(["strong", "em", "u", "s", "sup", "sub"])
        {
            if enabled {
                out = format!("<{tag}>{out}</{tag}>")
            }
        }
    }
    out
}
impl Projector<'_> {
    /// 表题单列为题注，不在表格中保留两份。
    pub(super) fn table(&mut self, id: NodeId, style: Style) -> Result<Blocks> {
        let markup = self.render_node(id, style, None)?;
        if markup.is_empty() {
            return Ok(vec![]);
        }
        let mut out = vec![Block::new(json!({"type":"table","content":markup}))];
        if let Some(c) = self
            .tree
            .child_elements(id)
            .find(|&i| name(&self.tree[i]) == "caption")
        {
            let s = self.css.resolve(&self.tree[c], style);
            if !s.subtree_hidden {
                let text = plain(&self.visible(c, s));
                if !text.is_empty() {
                    out.push(Block::simple("table_caption", &text))
                }
            }
        }
        Ok(out)
    }
    /// 目录行的所有内部链接必须指向同一处，且行文字与目标标题匹配。
    fn row_target(&mut self, id: NodeId) -> Option<String> {
        let mut target = None;
        for i in self
            .tree
            .elements(id)
            .filter(|&i| name(&self.tree[i]) == "a")
        {
            let Some(href) = attr(&self.tree[i], "href") else {
                continue;
            };
            let link = self.resources.link(href)?;
            if !link.starts_with('#') || target.as_ref().is_some_and(|t| *t != link) {
                return None;
            }
            target = Some(link)
        }
        let target = target?;
        let label = self.resources.label(&target[1..])?;
        let cells = self
            .tree
            .child_elements(id)
            .filter(|&i| matches!(name(&self.tree[i]), "td" | "th"))
            .map(|i| plain(&self.tree.raw_text(i)))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let row = plain(&cells);
        let cm = icu_casemap::CaseMapper::new();
        (!row.is_empty() && cm.fold_string(&row) == cm.fold_string(&plain(label))).then_some(target)
    }
    /// 只对纯行内内容的非空格子补全目录跳转。
    fn can_link(&self, id: NodeId) -> bool {
        !plain(&self.tree.raw_text(id)).is_empty()
            && self.tree.descendants(id).all(|i| {
                matches!(
                    name(&self.tree[i]),
                    "#text"
                        | "b"
                        | "br"
                        | "code"
                        | "em"
                        | "i"
                        | "s"
                        | "span"
                        | "strong"
                        | "sub"
                        | "sup"
                        | "u"
                )
            })
    }
    /// 以原顺序渲染子节点并去除未允许的包装属性。
    fn render_node(&mut self, id: NodeId, parent: Style, target: Option<&str>) -> Result<String> {
        let n = &self.tree[id];
        let style = self.css.resolve(n, parent);
        let tag = name(n);
        if style.subtree_hidden
            || tag == "caption"
            || skipped(tag)
            || style.visibility_hidden && matches!(tag, "img" | "br" | "math")
        {
            return Ok(String::new());
        }
        match tag {
            "br" => return Ok("<br>".into()),
            "math" => {
                return Ok(if let Some(f) = formula::extract(self.tree, id) {
                    format!("<eq>{}</eq>", escape(&f.latex, false))
                } else {
                    escape(&plain(&self.visible(id, style)), false)
                });
            }
            "img" => {
                let alt = escape(n.attr("alt").unwrap_or("").trim(), true);
                return Ok(
                    if let Some(img) = self.resources.image(n.attr("src").unwrap_or(""))? {
                        format!("<img src=\"{}\" alt=\"{alt}\">", escape(img.source(), true))
                    } else {
                        alt
                    },
                );
            }
            _ => (),
        }
        let row;
        let target = if tag == "tr" {
            row = self.row_target(id);
            row.as_deref()
        } else {
            target
        };
        let mut attrs = String::new();
        if matches!(tag, "td" | "th") {
            for key in ["colspan", "rowspan", "scope"] {
                if let Some(s) = attr(n, key) {
                    if key == "scope" && matches!(s, "col" | "colgroup" | "row" | "rowgroup") {
                        write!(attrs, " {key}=\"{s}\"").unwrap()
                    } else if let Some(value) = bounded(s) {
                        write!(attrs, " {key}=\"{value}\"").unwrap()
                    }
                }
            }
        } else if matches!(tag, "col" | "colgroup")
            && let Some(v) = n.attr("span").and_then(bounded)
        {
            write!(attrs, " span=\"{v}\"").unwrap()
        } else if tag == "a"
            && let Some(url) = self.resources.link(n.attr("href").unwrap_or(""))
        {
            write!(attrs, " href=\"{}\"", escape(&url, true)).unwrap()
        }
        let mut inner = String::new();
        for &i in &n.children {
            if self.tree[i].is_element() {
                inner.push_str(&self.render_node(i, style, target)?)
            } else if !style.visibility_hidden && self.tree[i].name == "#text" {
                inner.push_str(&formatted(&self.tree[i].value, style.text))
            }
        }
        if !matches!(
            tag,
            "a" | "b"
                | "code"
                | "col"
                | "colgroup"
                | "em"
                | "i"
                | "p"
                | "s"
                | "span"
                | "strong"
                | "sub"
                | "sup"
                | "table"
                | "tbody"
                | "td"
                | "tfoot"
                | "th"
                | "thead"
                | "tr"
                | "u"
        ) || style.visibility_hidden && inner.is_empty()
        {
            return Ok(inner);
        }
        if matches!(tag, "td" | "th")
            && let Some(link) = target
            && self.can_link(id)
        {
            inner = format!("<a href=\"{}\">{inner}</a>", escape(link, true))
        }
        Ok(format!("<{tag}{attrs}>{inner}</{tag}>"))
    }
}
