//! 转换器之间的展示布局差异。编号、行和环境边界仍按 MiTeX 原始词法范围识别。
use super::{FormulaResult, UNKNOWN, formula, split_formula_tag};
use docvortex_common::content::tex::{BraceKind, CommandName, Token, outer_environment, tokens};
use mitex_parser::{CommandSpec, command_preludes::TEX_CMD2, syntax::SyntaxKind};
use std::borrow::Cow;

/// 仅处理原命令对应的字形，避免改动文字内容中原本存在的 Unicode 字符。
pub(super) fn symbols(source: &str) -> Cow<'_, str> {
    if !source.contains('\\') {
        return Cow::Borrowed(source);
    }
    let mut out = String::new();
    let mut end = 0;
    let mut stream = tokens(source).peekable();
    while let Some((token, r)) = stream.next() {
        if !matches!(token, Token::CommandName(_)) {
            continue;
        }
        let mut right = r.end;
        let symbol = match &source[r.clone()] {
            r"\cdot" => "·",
            r"\bullet" => "•",
            r"\perp" => "⟂",
            r"\not" => {
                let Some((_, next)) = stream.peek() else {
                    continue;
                };
                let symbol = match &source[next.clone()] {
                    r"\simeq" => "≄",
                    r"\approx" => "≉",
                    r"\cong" => "≇",
                    _ => continue,
                };
                right = next.end;
                stream.next();
                symbol
            }
            _ => continue,
        };
        out.push_str(&source[end..r.start]);
        out.push_str(symbol);
        end = right;
    }
    if end == 0 {
        return Cow::Borrowed(source);
    }
    out.push_str(&source[end..]);
    Cow::Owned(out)
}
/// 划分顶层对齐行和列，仅识别最外层的控制符，不展开或解释单元格公式。
fn rows(body: &str) -> Vec<(&str, usize, bool)> {
    let mut result = vec![];
    let mut depth = 0usize;
    let mut start = 0;
    let mut columns = 1;
    let mut auto = true;
    for (t, r) in tokens(body) {
        match t {
            Token::Left(BraceKind::Curly) | Token::CommandName(CommandName::BeginEnvironment) => {
                depth += 1
            }
            Token::Right(BraceKind::Curly) | Token::CommandName(CommandName::EndEnvironment) => {
                depth = depth.saturating_sub(1)
            }
            _ if depth != 0 => {}
            Token::NewLine => {
                result.push((&body[start..r.start], columns, auto));
                auto = true;
                columns = 1;
                start = r.end;
            }
            Token::Ampersand => columns += 1,
            Token::CommandName(_) if matches!(&body[r], r"\notag" | r"\nonumber") => auto = false,
            _ => {}
        }
    }
    if !body[start..].trim().is_empty() {
        result.push((&body[start..], columns, auto))
    }
    result
}
/// 编号列没有对齐符。单组、双列和多组对齐的间距需在插入编号前按正文计算。
pub(crate) fn column_spacing(source: &str) -> Option<&'static str> {
    let (name, range) = outer_environment(source)?;
    let (name, body) = if matches!(name, "equation" | "equation*") {
        let body = source[range].trim();
        let (name, scope) = outer_environment(body)?;
        (name, &body[scope])
    } else {
        (name, &source[range])
    };
    if !matches!(name, "align" | "align*" | "aligned") {
        return None;
    }
    Some(match rows(body).iter().map(|r| r.1).max()? {
        0 | 1 => "0.3em",
        2 | 3 => "0em 0.3em",
        _ => "0em 2em",
    })
}
/// 公式编号只附加到明确的行尾，不把原始标签键写入可见文字。
fn numbered(value: &str, auto: Option<usize>) -> String {
    let (body, tag) = split_formula_tag(value);
    let mut visible = body.to_owned();
    // v0.11.2 将显式标签放在正文末尾。自动编号单独占一列，只有取消编号的行不递增。
    if let Some(tag) = tag {
        visible.push_str(&format!(r"\text{{({tag})}}"));
    }
    if let Some(n) = auto {
        visible.push_str(&format!(r"&\text{{({n})}}"));
    }
    visible
}
/// 显式保留 align 的逐行编号与 notag 语义。无编号 equation 的换行适配为单列展示。
pub(super) fn layout(source: &str) -> Cow<'_, str> {
    if let Some((name, scope)) = outer_environment(source) {
        let body = &source[scope];
        if matches!(name, "align" | "align*") {
            let rows = rows(body);
            let count = rows.iter().map(|r| r.1).max().unwrap_or(1);
            let numbered_env = name == "align";
            if count > 128 {
                return Cow::Borrowed(source);
            }
            let mut number = 0;
            let mut result = vec![];
            for (row, _, auto) in rows {
                let seq = (numbered_env && auto).then(|| {
                    number += 1;
                    number
                });
                let row = if auto {
                    Cow::Borrowed(row)
                } else {
                    Cow::Owned(row.replace(r"\notag", "").replace(r"\nonumber", ""))
                };
                result.push(numbered(&row, seq))
            }
            let spec = "rl".repeat(count.div_ceil(2));
            let tag_column = if numbered_env { "c" } else { "" };
            return Cow::Owned(format!(
                r"\begin{{array}}{{{}{tag_column}}}{}\end{{array}}",
                &spec[..count],
                result.join(r"\\")
            ));
        }
        if matches!(name, "equation" | "equation*" | "displaymath") {
            if body.contains(r"\\") && rows(body).len() > 1 {
                return Cow::Owned(format!(r"\begin{{gathered}}{body}\end{{gathered}}"));
            }
            if body.contains(r"\tag") {
                return Cow::Owned(numbered(body, None));
            }
        }
    }
    if source.contains(r"\tag") {
        Cow::Owned(numbered(source, None))
    } else {
        Cow::Borrowed(source)
    }
}
/// 兼容原版电子书在孤立分式只有分子时的单子节点 MathML。仅信任语法树返回的唯一参数。
pub(super) fn incomplete_fraction(latex: &str, display: bool) -> FormulaResult<String> {
    if !latex.starts_with(r"\frac{")
        || latex.len() > 4096
        || latex.matches(['{', '\\']).count() > 96
    {
        return Err(UNKNOWN.into());
    }
    let spec = CommandSpec::new([("frac".into(), TEX_CMD2)].into_iter().collect());
    let syntax = mitex_parser::parse_without_macro(latex, spec);
    let mut items = syntax.children();
    let cmd = items
        .next()
        .filter(|n| n.kind() == SyntaxKind::ItemCmd)
        .ok_or(UNKNOWN)?;
    if items.next().is_some() || cmd.text() != latex {
        return Err(UNKNOWN.into());
    }
    let mut args = cmd
        .children()
        .filter(|n| n.kind() == SyntaxKind::ClauseArgument);
    let group = args
        .next()
        .and_then(|n| n.first_child())
        .filter(|n| n.kind() == SyntaxKind::ItemCurly)
        .ok_or(UNKNOWN)?;
    if args.next().is_some() {
        return Err(UNKNOWN.into());
    }
    let arg = group.text().to_string();
    let inner = arg.strip_prefix('{').ok_or(UNKNOWN)?;
    let numerator = inner.strip_suffix('}').unwrap_or(inner);
    let (_, content) = formula(numerator, display)?;
    let (header, body) = content.split_once('>').ok_or(UNKNOWN)?;
    let body = body.strip_suffix("</math>").ok_or(UNKNOWN)?;
    Ok(format!(
        "{header}><mrow><mfrac><mrow>{body}</mrow></mfrac></mrow></math>"
    ))
}
