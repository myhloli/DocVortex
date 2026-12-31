//! 展示数学环境、简单标签和末端编号。借用 MiTeX 的原始词法范围，不展开宏。
use crate::unicode::is_space;
use logos::Logos;
pub use mitex_lexer::{BraceKind, CommandName, Token};
use mitex_spec::CommandSpec;
use std::sync::Arc;
use std::{borrow::Cow, ops::Range, sync::LazyLock};
use tex2word_latexwalker::{
    ContextDb, LatexWalker, Node, NodeKind, ParsingState, Stop, chars::is_word,
};

/// 以原文的 UTF-8 字节区间枚举词法单元。保留空白和注释，调用方决定环境作用域。
pub fn tokens(source: &str) -> impl Iterator<Item = (Token, Range<usize>)> + '_ {
    static SPEC: LazyLock<CommandSpec> = LazyLock::new(|| CommandSpec::new(Default::default()));
    Token::lexer_with_extras(source, (SPEC.clone(), 0..0))
        .spanned()
        .map(|(tok, range)| (tok.unwrap_or(Token::Error), range))
}
/// 找出相邻的花括号参数，跳过参数前空白。遇到未闭合输入不推测缺失界限。
pub fn arguments<const N: usize>(source: &str, start: usize) -> Option<[Range<usize>; N]> {
    let mut stream = tokens(source.get(start..)?);
    let mut args = std::array::from_fn(|_| 0..0);
    for slot in &mut args {
        let (tok, range) =
            stream.find(|(t, _)| !matches!(t, Token::Whitespace | Token::LineBreak))?;
        if tok != Token::Left(BraceKind::Curly) {
            return None;
        }
        let mut depth = 1;
        let right = loop {
            let (tok, r) = stream.next()?;
            match tok {
                Token::Left(BraceKind::Curly) => depth += 1,
                Token::Right(BraceKind::Curly) => {
                    depth -= 1;
                    if depth == 0 {
                        break r.start;
                    }
                }
                _ => {}
            }
        };
        *slot = start + range.end..start + right;
    }
    Some(args)
}
/// 只剥离末端完整编号。空白、嵌套分组和转义花括号均按源文本返回。
pub fn split_formula_tag(content: &str) -> (&str, Option<&str>) {
    let trimmed = content.trim_end_matches(is_space);
    if trimmed.ends_with('}') && trimmed.contains(r"\tag") {
        let mut candidate = None;
        for (t, r) in tokens(trimmed) {
            if matches!(t, Token::CommandName(_))
                && &trimmed[r.clone()] == r"\tag"
                && let Some([arg]) = arguments(trimmed, r.end)
                && arg.end + 1 == trimmed.len()
            {
                candidate = Some((
                    trimmed[..r.start].trim_end_matches(is_space),
                    Some(trimmed[arg].trim_matches(is_space)),
                ))
            }
        }
        if let Some(result) = candidate {
            return result;
        }
    }
    (content, None)
}
/// 检查可剥离的单一外层环境，返回原始正文边界。
pub fn outer_environment(source: &str) -> Option<(&str, Range<usize>)> {
    let mut stream = tokens(source);
    let (Token::CommandName(CommandName::BeginEnvironment), begin) = stream.next()? else {
        return None;
    };
    let name = source[..begin.end]
        .split_once('{')?
        .1
        .strip_suffix('}')?
        .trim();
    let mut level = 1;
    for (t, r) in stream {
        match t {
            Token::CommandName(CommandName::BeginEnvironment) => level += 1,
            Token::CommandName(CommandName::EndEnvironment) => {
                level -= 1;
                if level == 0 {
                    return (r.end == source.len()
                        && source[r.clone()]
                            .split_once('{')?
                            .1
                            .strip_suffix('}')?
                            .trim()
                            == name)
                        .then_some((name, begin.end..r.start));
                }
            }
            _ => {}
        }
    }
    None
}
/// 仅删除当前公式根层的纯文字标签。替换为空格，避免相邻命令因删除标签而合并。
fn without_labels(source: &str, single: bool) -> Result<String, &'static str> {
    // 渲染入口也可收到外部构造的深层公式，深输入在有界栈上完成解析。
    if source.matches(['{', '\\', '$']).take(25).count() > 24 {
        return std::thread::scope(|scope| {
            std::thread::Builder::new()
                .stack_size(32 << 20)
                .spawn_scoped(scope, || labels(source, single))
                .map_err(|_| "无法建立公式解析栈")?
                .join()
                .map_err(|_| "公式解析失败")?
        });
    }
    labels(source, single)
}
/// 由 LatexWalker 判定真实外层及参数类型，连续标点等特殊词元不属于纯文字标签。
fn labels(source: &str, single: bool) -> Result<String, &'static str> {
    static DB: LazyLock<Arc<ContextDb>> = LazyLock::new(|| Arc::new(ContextDb::default_db()));
    let walker = LatexWalker::new(source, DB.clone()).strict(300_000, 330);
    let (nodes, _, _) = walker
        .get_latex_nodes(0, &Stop::default(), &ParsingState::default())
        .map_err(|_| "公式分组不完整")?;
    let nodes = match nodes.as_slice() {
        [n] if n.is_environment() => n.nodelist().unwrap_or_default(),
        _ if single => return Err("标签不在独立展示环境中"),
        nodes => nodes,
    };
    let mut found = 0;
    let mut body = String::new();
    for n in nodes {
        if n.macroname() != Some("label") {
            body.push_str(n.latex_verbatim());
            continue;
        }
        let arg = n
            .nodeargd()
            .and_then(|p| p.argnlist.first())
            .and_then(Option::as_ref)
            .ok_or("公式标签不是简单文本")?;
        if !matches!(&arg.kind,NodeKind::Group{nodelist,..}if nodelist.iter().all(Node::is_chars)) {
            return Err("公式标签不是简单文本");
        }
        let text = arg.latex_verbatim();
        let key = text[1..text.len() - 1].trim_matches(is_space);
        if single
            && (key.is_empty()
                || !key
                    .chars()
                    .all(|c| is_word(c) || ":.,+/*=()'! -".contains(c)))
        {
            return Err("标签键含有特殊字符");
        }
        found += 1;
        body.push(' ');
    }
    if single && (found != 1 || body.contains(r"\label")) {
        return Err("无法确定唯一的外层标签");
    }
    if body.trim_matches(is_space).is_empty() {
        return Err("公式没有可转换的正文");
    }
    let first = nodes.first().ok_or("公式没有可转换的正文")?;
    let last = nodes.last().unwrap();
    Ok(format!(
        "{}{}{}",
        &source[..first.pos],
        body,
        &source[last.pos + last.len..]
    ))
}
/// 仅为目标转换器适配外层标签和 eqnarray 三列布局。
pub fn display_source(source: &str, single_label: bool) -> Result<Cow<'_, str>, &'static str> {
    let value = if source.contains(r"\label") {
        Cow::Owned(without_labels(source, single_label)?)
    } else {
        Cow::Borrowed(source)
    };
    for name in ["eqnarray", "eqnarray*"] {
        let begin = format!(r"\begin{{{name}}}");
        if let Some(body) = value
            .strip_prefix(&begin)
            .and_then(|v| v.strip_suffix(&format!(r"\end{{{name}}}")))
            && !body.contains(&begin)
        {
            return Ok(Cow::Owned(format!(
                r"\begin{{array}}{{rcl}}{body}\end{{array}}"
            )));
        }
    }
    Ok(value)
}
/// 解析阶段只投影可确认的展示环境，动态编号和多标签保持原文。
pub fn portable_display(source: &str) -> Option<String> {
    if !source.starts_with(r"\begin{")
        || source.contains(r"\tag")
        || source.chars().count() > 20_000
    {
        return None;
    }
    let result = display_source(source, true).ok()?;
    for star in ["", "*"] {
        let begin = format!(r"\begin{{multline{star}}}");
        if let Some(body) = result
            .strip_prefix(&begin)
            .and_then(|s| s.strip_suffix(&format!(r"\end{{multline{star}}}")))
        {
            if body.contains(&begin) || body.contains(r"\notag") || body.contains(r"\nonumber") {
                return None;
            }
            return Some(format!(
                r"\begin{{equation{star}}}\begin{{gathered}}{body}\end{{gathered}}\end{{equation{star}}}"
            ));
        }
    }
    (result != source).then(|| result.into_owned())
}

/// 至多剥掉四层明确的成对外分隔符，保留未配对内容。
pub fn strip_formula_delimiters(value: &str) -> &str {
    let mut s = value.trim();
    for _ in 0..4 {
        let next = [("$$", "$$"), ("\\[", "\\]"), ("\\(", "\\)"), ("$", "$")]
            .into_iter()
            .find_map(|(l, r)| {
                s.strip_prefix(l)?
                    .strip_suffix(r)
                    .filter(|inner| !inner.is_empty())
            });
        let Some(inner) = next else { break };
        s = inner.trim()
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 选择性清理标签，不能误删文本命令中的标签或转义的编号。
    #[test]
    fn labels() {
        assert_eq!(
            split_formula_tag(r"x\tag { A_{n} }  "),
            ("x", Some("A_{n}"))
        );
        assert_eq!(split_formula_tag(r"x\\tag{a}").1, None);
        assert_eq!(
            display_source(r"\text{\label{a}}", false).unwrap(),
            r"\text{\label{a}}"
        );
        assert_eq!(
            portable_display(r"\begin{eqnarray*}a&=&b\label{x}\end{eqnarray*}").unwrap(),
            r"\begin{array}{rcl}a&=&b \end{array}"
        );
    }
}
