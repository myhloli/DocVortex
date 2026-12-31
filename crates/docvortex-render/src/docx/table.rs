//! 可编辑 Word 表格。网格和媒体统一提交，任何单元格失败都不会留下残缺表格。
use super::{
    Rendered, Renderer, WIDTH,
    inline::{paragraph, simple},
    picture::CENTER,
};
use crate::grid::{Grid, Layout, MAX_NESTED_TABLE_DEPTH, parse_tables};
use docvortex_common::{
    markup::{Markup, NodeId, ROOT},
    unicode::is_space,
};
use docvortex_schema::{
    InlineSpan, InlineStyle, LinkPolicy, normalize_inline_spans, sanitize_hyperlink_target,
};
use std::fmt::Write;

const MARGINS: &str = r#"<w:vAlign w:val="center"/><w:tcMar><w:top w:w="100" w:type="dxa"/><w:start w:w="120" w:type="dxa"/><w:bottom w:w="100" w:type="dxa"/><w:end w:w="120" w:type="dxa"/></w:tcMar>"#;
// 与 w:tcMar 的 start 和 end 各 120 twip 对应。
const CELL_INSETS: usize = 240;

/// 原始宽度用于保持固定版的列数校验，实际排版只占父单元格扣除内边距后的区域。
#[derive(Clone, Copy)]
struct TableWidth {
    nominal: usize,
    available: usize,
}

const SPACING: &str = r#"<w:spacing w:after="0" w:line="240" w:lineRule="auto"/>"#;
const BR: &str = "<w:r><w:br/></w:r>";

#[derive(Default)]
struct CellBody {
    xml: String,
    current: String,
    center: bool,
}
impl CellBody {
    /// 嵌套表前后和段落边界需要独立段落，保留 Word 要求的末尾空段。
    fn flush(&mut self) {
        let mut props = SPACING.to_owned();
        if self.center {
            props.push_str(CENTER)
        }
        self.xml.push_str(&paragraph("", &props, &self.current));
        self.current.clear();
        self.center = false;
    }
}

/// 单元格和链接标签共用的行内样式继承。
fn inherit(mut styles: Vec<InlineStyle>, tag: &str) -> Vec<InlineStyle> {
    use InlineStyle::*;
    let value = match tag {
        "strong" | "b" => Bold,
        "em" | "i" => Italic,
        "u" => Underline,
        "s" => Strikethrough,
        "sub" => Subscript,
        "sup" => Superscript,
        _ => return styles,
    };
    if !styles.contains(&value) {
        styles.push(value);
        styles.sort_unstable()
    }
    styles
}
/// 抽取表格文字和公式，保留有效空白。空 eq 不产生占位。
fn leaf(tree: &Markup, node: NodeId, styles: &[InlineStyle]) -> Option<InlineSpan> {
    let tag = &tree[node];
    match tag.name.as_str() {
        "#text" | "#comment" | "#doctype" | "br" => {
            let text = if tag.name == "br" { "\n" } else { &tag.value };
            (!text.is_empty()).then(|| InlineSpan::Text {
                content: text.into(),
                styles: styles.to_vec(),
            })
        }
        "eq" => {
            let text = tree.text(node, "", false);
            let text = text.trim_matches(is_space);
            (!text.is_empty()).then(|| InlineSpan::EquationInline {
                content: text.into(),
            })
        }
        _ => None,
    }
}
/// 对链接内部仅收集行内容，屏蔽嵌套链接与不属于标签文字的图片及子表。
fn link(tree: &Markup, root: NodeId, styles: Vec<InlineStyle>) -> Vec<InlineSpan> {
    let mut todo = vec![(root, styles)];
    let mut spans = vec![];
    while let Some((id, styles)) = todo.pop() {
        let tag = &tree[id];
        if let Some(span) = leaf(tree, id, &styles) {
            spans.push(span);
            continue;
        }
        if matches!(tag.name.as_str(), "img" | "table" | "eq") || id != root && tag.name == "a" {
            continue;
        }
        let styles = inherit(styles, &tag.name);
        todo.extend(
            tag.children
                .iter()
                .rev()
                .map(|&child| (child, styles.clone())),
        );
    }
    let spans = normalize_inline_spans(spans);
    if !spans.is_empty()
        && let Some(url) = tree[root]
            .attr("href")
            .and_then(|s| sanitize_hyperlink_target(s, LinkPolicy::INLINE))
    {
        return vec![InlineSpan::Hyperlink {
            url: url.into(),
            content: spans,
        }];
    }
    spans
}

enum Event {
    Node(NodeId, Vec<InlineStyle>),
    Marker(String),
}
impl Renderer<'_> {
    /// 一份 HTML 可包含多个表格，只有全部创建成功后才写入正文。
    pub(super) fn tables(&mut self, source: &str) -> Rendered {
        let mark = self.package.mark();
        let tree = Markup::parse_explicit(source);
        let result = self.table_set(
            &tree,
            ROOT,
            TableWidth {
                nominal: WIDTH,
                available: WIDTH,
            },
            1,
        );
        if result.is_err() {
            self.package.rollback(mark)
        }
        result
    }
    /// 每次只处理当前层，列宽不能小于一个 twip。
    fn table_set(
        &mut self,
        tree: &Markup,
        root: NodeId,
        space: TableWidth,
        depth: usize,
    ) -> Rendered {
        if depth > MAX_NESTED_TABLE_DEPTH {
            return Err(format!(
                "Nested table depth exceeds {MAX_NESTED_TABLE_DEPTH}"
            ));
        }
        let mut out = String::new();
        for grid in parse_tables(tree, root, Layout::Word)? {
            self.grid(&mut out, tree, &grid, space, depth)?;
        }
        Ok(out)
    }
    /// 在余数列上从左到右分配额外宽度，纵向延续格保持起始格的列跨度。
    fn grid(
        &mut self,
        out: &mut String,
        tree: &Markup,
        grid: &Grid,
        space: TableWidth,
        depth: usize,
    ) -> Result<(), String> {
        let cols = grid.column_count;
        if cols == 0 || space.nominal < cols {
            return Err("width_twips is too small for the table column count".into());
        }
        // 过窄时沿用原宽度，既不创建零宽列，也不改变固定版的拒绝边界。
        let width = if space.available < cols {
            space.nominal
        } else {
            space.available
        };
        let edge = |w: usize, col: usize| (w / cols) * col + col.min(w % cols);
        let offset = |col: usize| edge(width, col);
        write!(out,r#"<w:tbl><w:tblPr><w:tblStyle w:val="TableGrid"/><w:tblW w:type="dxa" w:w="{width}"/><w:tblLayout w:type="fixed"/><w:tblLook w:firstColumn="1" w:firstRow="1" w:lastColumn="0" w:lastRow="0" w:noHBand="0" w:noVBand="1" w:val="04A0"/></w:tblPr><w:tblGrid>"#).unwrap();
        for c in 0..cols {
            write!(out, r#"<w:gridCol w:w="{}"/>"#, offset(c + 1) - offset(c)).unwrap()
        }
        out.push_str("</w:tblGrid>");
        for (row, cells) in grid.rows().into_iter().enumerate() {
            out.push_str("<w:tr>");
            if grid.header_rows.contains(&row) {
                out.push_str(r#"<w:trPr><w:tblHeader w:val="1"/></w:trPr>"#)
            }
            let mut cells = cells.into_iter().peekable();
            let mut c = 0;
            while c < cols {
                let origin = cells.next_if(|cell| cell.column == c);
                let span = origin.map_or(1, |cell| cell.colspan);
                let cell_width = offset(c + span) - offset(c);
                write!(
                    out,
                    r#"<w:tc><w:tcPr><w:tcW w:type="dxa" w:w="{cell_width}"/>"#
                )
                .unwrap();
                if span > 1 {
                    write!(out, r#"<w:gridSpan w:val="{span}"/>"#).unwrap()
                }
                if let Some(cell) = origin
                    && cell.row == row
                {
                    if cell.rowspan > 1 {
                        out.push_str(r#"<w:vMerge w:val="restart"/>"#)
                    }
                    out.push_str(MARGINS);
                    out.push_str("</w:tcPr>");
                    let inner = TableWidth {
                        nominal: edge(space.nominal, c + span) - edge(space.nominal, c),
                        available: cell_width.saturating_sub(CELL_INSETS),
                    };
                    out.push_str(&self.cell(tree, cell.tag, inner, depth)?);
                } else {
                    if origin.is_some() {
                        out.push_str("<w:vMerge/>")
                    }
                    out.push_str("</w:tcPr><w:p/>");
                }
                out.push_str("</w:tc>");
                c += span;
            }
            out.push_str("</w:tr>")
        }
        out.push_str("</w:tbl>");
        Ok(())
    }
    /// 以显式栈收集单元格正文与列表，只对子表进行有界递归。
    fn cell(&mut self, tree: &Markup, root: NodeId, space: TableWidth, depth: usize) -> Rendered {
        let mut body = CellBody {
            current: "<w:r/>".into(),
            ..Default::default()
        };
        let styles = if tree[root].name == "th" {
            vec![InlineStyle::Bold]
        } else {
            vec![]
        };
        let mut stack = tree[root]
            .children
            .iter()
            .rev()
            .map(|&id| Event::Node(id, styles.clone()))
            .collect::<Vec<_>>();
        while let Some(event) = stack.pop() {
            let (id, styles) = match event {
                Event::Node(id, styles) => (id, styles),
                Event::Marker(s) => {
                    if !body.current.is_empty() {
                        body.current.push_str(BR)
                    }
                    body.current.push_str(&simple(&s));
                    continue;
                }
            };
            let tag = &tree[id];
            if tag.parent == Some(root)
                && matches!(tag.name.as_str(), "p" | "div")
                && !body.current.is_empty()
            {
                body.flush()
            }
            match tag.name.as_str() {
                "table" => {
                    body.flush();
                    body.xml
                        .push_str(&self.table_set(tree, id, space, depth + 1)?)
                }
                "img" => {
                    let max = space.available.max(1) * 635;
                    body.current.push_str(&self.html_image(
                        tag.attr("src").unwrap_or_default(),
                        tag.attr("alt").unwrap_or_default(),
                        max,
                        &mut body.center,
                    )?)
                }
                "br" => body.current.push_str(BR),
                "a" => body
                    .current
                    .push_str(&self.inline(&link(tree, id, styles), false)),
                "ul" | "ol" => {
                    let start = tag
                        .attr("start")
                        .and_then(|s| s.trim().parse::<i64>().ok())
                        .unwrap_or(1);
                    let items: Vec<_> = tag
                        .children
                        .iter()
                        .filter(|&&x| tree[x].name == "li")
                        .collect();
                    for (n, &item) in items.into_iter().enumerate().rev() {
                        stack.push(Event::Node(item, styles.clone()));
                        let marker = if tag.name == "ol" {
                            format!("{}. ", i128::from(start) + n as i128)
                        } else {
                            "- ".into()
                        };
                        stack.push(Event::Marker(marker))
                    }
                }
                "#text" | "#comment" | "#doctype" | "eq" => {
                    if let Some(span) = leaf(tree, id, &styles) {
                        body.current.push_str(&self.inline(&[span], false))
                    }
                }
                name => {
                    let styles = inherit(styles, name);
                    stack.extend(
                        tag.children
                            .iter()
                            .rev()
                            .map(|&i| Event::Node(i, styles.clone())),
                    )
                }
            }
        }
        body.flush();
        Ok(body.xml)
    }
}
