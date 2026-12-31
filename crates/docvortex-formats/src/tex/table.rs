//! 只对解析器已经确认的顶层行列应用表格规则。
use super::*;
use docvortex_common::assets::escape_html;
use inline::Part;
use std::{collections::HashMap, fmt::Write};

type Row<'a> = Vec<Vec<&'a Node>>;
/// 公式与参数分组内部的 & 不参与分列，嵌套环境让整表保持原状。
fn rows(nodes: &[Node]) -> Option<Vec<Row<'_>>> {
    let mut out = vec![];
    let mut row: Row<'_> = vec![vec![]];
    for n in nodes {
        match &n.kind {
            NodeKind::Environment { .. } => return None,
            NodeKind::Comment { .. } => continue,
            NodeKind::Specials { specials_chars, .. } if specials_chars == "&" => row.push(vec![]),
            _ => match n.macroname() {
                Some("\\" | "tabularnewline") => {
                    out.push(row);
                    row = vec![vec![]]
                }
                Some(
                    "hline" | "cline" | "toprule" | "midrule" | "bottomrule" | "cmidrule" | "rule"
                    | "specialrule",
                ) => {}
                _ => row.last_mut()?.push(n),
            },
        }
    }
    if row.len() > 1
        || row[0]
            .iter()
            .any(|n| n.chars().is_none_or(|s| !s.trim().is_empty()))
    {
        out.push(row)
    }
    (!out.is_empty()).then_some(out)
}
impl Converter {
    /// 跨行区间只能覆盖空位。列数不齐或覆盖冲突则原地保留，先于展开检查累计预算。
    pub(super) fn table(&mut self, nodes: &[Node]) -> Result<Option<Vec<Value>>> {
        let Some(rows) = rows(nodes) else {
            return Ok(None);
        };
        let height = rows.len();
        let mut width = None;
        let mut covered = HashMap::new();
        let mut out = vec![Value::from("<table><tbody>")];
        for (y, row) in rows.into_iter().enumerate() {
            let mut x = 0;
            out.push("<tr>".into());
            for cell in row {
                let visible = cell
                    .iter()
                    .copied()
                    .filter(|n| n.chars().is_none_or(|s| !s.trim().is_empty()))
                    .collect::<Vec<_>>();
                if covered.get(&x).is_some_and(|&end| end > y) {
                    if !visible.is_empty() {
                        return Ok(None);
                    }
                    x += 1;
                    continue;
                }
                let mut attrs = String::new();
                let mut colspan = 1usize;
                let merged = visible
                    .iter()
                    .find(|n| matches!(n.macroname(), Some("multicolumn" | "multirow")));
                let selected = if let Some(n) = merged {
                    if visible.len() != 1 {
                        return Ok(None);
                    }
                    let value = source(argument(n, 0));
                    let count = value.trim();
                    if count.len() > 6 || !count.bytes().all(|b| b.is_ascii_digit()) {
                        return Ok(None);
                    }
                    let Some(size) = count.parse::<usize>().ok().filter(|s| *s > 0) else {
                        return Ok(None);
                    };
                    if n.macroname() == Some("multirow") {
                        if y + size > height {
                            return Ok(None);
                        }
                        covered.insert(x, y + size);
                        attrs = format!(" rowspan=\"{size}\"")
                    } else {
                        colspan = size;
                        attrs = format!(" colspan=\"{size}\"")
                    }
                    argument(n, -1).iter().map(Part::Parsed).collect::<Vec<_>>()
                } else {
                    cell.into_iter().map(Part::Parsed).collect::<Vec<_>>()
                };
                if self.table_slots + (x + colspan) * height
                    > limit("tex.table.MAX_GRID_SLOTS", 4_000_000)
                {
                    return Err(DocumentError::limit(
                        "TeX tables exceed the grid limit",
                        None,
                    ));
                }
                if colspan > 1
                    && (x..x + colspan).any(|i| covered.get(&i).is_some_and(|&end| end > y))
                {
                    return Ok(None);
                }
                out.push(format!("<td{attrs}>").into());
                out.push(Value::Array(self.parts(&selected, &[], true)?));
                out.push("</td>".into());
                x += colspan
            }
            if width.is_some_and(|w| w != x) {
                return Ok(None);
            }
            width = Some(x);
            out.push("</tr>".into());
        }
        out.push("</tbody></table>".into());
        self.table_slots += height * width.unwrap_or_default();
        Ok(Some(out))
    }
}
/// 数学投影结束后一次性序列化单元格，所有字面文字按 HTML 上下文转义。
fn cell(out: &mut String, spans: &[Value]) {
    for span in spans {
        if span["type"] == "hyperlink" {
            let _ = write!(
                out,
                "<a href=\"{}\">",
                escape_html(span["url"].as_str().unwrap_or(""), true)
            );
            if let Some(children) = span["content"].as_array() {
                cell(out, children)
            }
            out.push_str("</a>");
            continue;
        }
        let mut s = escape_html(span["content"].as_str().unwrap_or(""), false);
        match span["type"].as_str() {
            Some("equation_inline") => {
                let _ = write!(out, "<eq>{s}</eq>");
            }
            Some("code_inline") => {
                let _ = write!(out, "<code>{s}</code>");
            }
            _ => {
                for (style, tag) in [
                    ("bold", "strong"),
                    ("italic", "em"),
                    ("superscript", "sup"),
                    ("subscript", "sub"),
                ] {
                    if span["styles"]
                        .as_array()
                        .is_some_and(|v| v.iter().any(|s| s == style))
                    {
                        s = format!("<{tag}>{s}</{tag}>")
                    }
                }
                out.push_str(&s.replace('\n', "<br/>"))
            }
        }
    }
}
/// 合并标签和完成归一化的单元格内容。
pub(super) fn html(parts: &[Value]) -> String {
    let mut out = String::new();
    for part in parts {
        match part {
            Value::String(s) => out.push_str(s),
            Value::Array(items) => cell(&mut out, items),
            _ => {}
        }
    }
    out
}
