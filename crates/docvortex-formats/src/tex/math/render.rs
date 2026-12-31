//! 有界求值只处理已登记的安全参数形状。每个片段均保留原始词元边界。
use super::*;

impl Math<'_> {
    /// 允许分组、单个字母数字和已知希腊字母充当无歧义的宏实参。
    fn argument(&mut self, n: &Node, stack: &[&str], args: &[String]) -> Attempt<String> {
        match &n.kind {
            NodeKind::Group { nodelist, .. } => self.render(nodelist, stack, args),
            NodeKind::Chars { chars }
                if chars.len() == 1 && chars.as_bytes()[0].is_ascii_alphanumeric() =>
            {
                Ok(chars.clone())
            }
            NodeKind::Macro { macroname, .. }
                if !self.defs.macros.contains_key(macroname) && VOCAB.greek.contains(macroname) =>
            {
                Ok(format!("\\{macroname}"))
            }
            _ => Err(Preserve),
        }
    }
    /// 以调用位置验证定义可见性，递归、冲突或宏体不完整时不产生局部替换。
    fn expand(
        &mut self,
        n: &Node,
        name: &str,
        stack: &[&str],
        args: &[String],
        accent: bool,
    ) -> Attempt<String> {
        let defs = self.defs;
        let def = &defs.macros[name];
        if self.position < def.start {
            return Err(Preserve);
        }
        if def.conflict.is_some_and(|at| self.position >= at) {
            self.warnings.warn(
                "tex_math_conflict",
                "Conflicting macro definitions; the original formula was retained.",
            );
            return Err(Preserve);
        }
        if stack.contains(&name) {
            self.warnings.warn(
                "tex_math_recursive",
                "Recursive math macro; the original formula was retained.",
            );
            return Err(Preserve);
        }
        if stack.len() >= limit("tex.math._MAX_DEPTH", 16) {
            return Err(Limit);
        }
        let groups = arguments(n);
        if def.body.is_empty() || groups.len() != def.count {
            return Err(Preserve);
        }
        if defs.packages.contains("physics")
            && matches!(name, "dv" | "pdv")
            && (!groups
                .iter()
                .all(|g| g.as_ref().is_some_and(Node::is_group))
                || n.source()[n.pos + n.len..]
                    .trim_start()
                    .starts_with(['{', '(']))
        {
            return Err(Preserve);
        }
        let values = groups
            .iter()
            .map(|g| self.argument(g.as_ref().ok_or(Preserve)?, stack, args))
            .collect::<Attempt<Vec<_>>>()?;
        if matches!(name, "mathbbm" | "mathds")
            && def.body == r"\mathbb{#1}"
            && !values
                .first()
                .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_uppercase())
        {
            return Err(Preserve);
        }
        let template = self.parse(&def.body)?;
        if accent
            && !matches!(template.as_slice(),[t] if t.is_group()||t.macroname().is_some_and(|key|VOCAB.fonts.contains(key)))
        {
            return Err(Preserve);
        }
        let mut stack = stack.to_vec();
        stack.push(name);
        self.render(&template, &stack, &values)
    }
    /// 对既知字体和数学命令从后向前替换分组内容，保持未修改参数的位置。
    fn structured(
        &mut self,
        node: &Node,
        name: &str,
        stack: &[&str],
        args: &[String],
    ) -> Attempt<String> {
        let mut text = node.latex_verbatim().to_owned();
        let groups = arguments(node);
        let groups = if name == "operatorname" {
            &groups[groups.len().saturating_sub(1)..]
        } else {
            groups
        };
        for g in groups.iter().rev().flatten() {
            if g.chars().is_some_and(|s| s != "#") && VOCAB.args.contains_key(name) {
                continue;
            }
            if g.is_group() {
                let inner = self.render(g.nodelist().unwrap_or_default(), stack, args)?;
                let start = g.pos.checked_sub(node.pos).ok_or(Preserve)?;
                let range = start + 1..start + g.len - 1;
                if text.get(range.clone()).is_none() {
                    return Err(Preserve);
                }
                text.replace_range(range, &inner);
            } else if VOCAB.fonts.contains(name) {
                let inner = if g.is_specials() {
                    let s = self.render(std::slice::from_ref(g), stack, args)?;
                    if s.len() != 1 || !s.as_bytes()[0].is_ascii_alphanumeric() {
                        return Err(Preserve);
                    }
                    s
                } else {
                    self.argument(g, stack, args)?
                };
                text = format!("\\{name}{{{inner}}}");
            } else {
                return Err(Preserve);
            }
        }
        Ok(text)
    }
    /// 仅在明确的文本、字体和算子语义下进行嵌套投影。
    fn command(
        &mut self,
        n: &Node,
        name: &str,
        stack: &[&str],
        args: &[String],
        accent: bool,
    ) -> Attempt<String> {
        let groups = arguments(n);
        let required = || {
            groups
                .last()
                .and_then(Option::as_ref)
                .filter(|g| g.is_group())
                .ok_or(Preserve)
        };
        let value =
            if self.defs.macros.contains_key(name) {
                self.expand(n, name, stack, args, accent)?
            } else if name == "ensuremath" {
                return self.render(required()?.nodelist().unwrap_or_default(), stack, args);
            } else if name == "operatorname" && groups.first().is_some_and(Option::is_some) {
                let text = required()?.latex_verbatim();
                let inner = text[1..text.len() - 1].replace(r"\,", " ");
                if !inner
                    .chars()
                    .all(|c| c.is_ascii_alphabetic() || c.is_whitespace())
                    || inner.trim().is_empty()
                {
                    return Err(Preserve);
                }
                format!("\\operatorname*{{{inner}}}")
            } else if VOCAB.fonts.contains(name)
                || VOCAB.args.contains_key(name)
                || name == "operatorname"
            {
                self.structured(n, name, stack, args)?
            } else if VOCAB.text.contains(name) {
                let group = required()?;
                if !group.nodelist().unwrap_or_default().iter().all(|n| {
                    n.is_chars() || matches!(n.macroname(), Some("," | "quad" | " " | "rm"))
                }) {
                    return Err(Preserve);
                }
                return Ok(if VOCAB.plain.contains(name) {
                    format!("\\text{}", group.latex_verbatim())
                } else {
                    n.latex_verbatim().to_owned()
                });
            } else if VOCAB.commands.contains(name)
                || (stack.is_empty() && matches!(name, "\\" | "label" | "nonumber" | "notag"))
            {
                return Ok(n.latex_verbatim().to_owned());
            } else {
                return Err(Preserve);
            };
        Ok(if accent {
            format!("{{{value}}}")
        } else {
            value
        })
    }
    /// 限制模板与实参组合后的总递归深度，允许其他公式继续处理。
    pub(super) fn render(
        &mut self,
        nodes: &[Node],
        stack: &[&str],
        args: &[String],
    ) -> Attempt<String> {
        if self.depth >= 330 {
            return Err(Limit);
        }
        self.depth += 1;
        let result = self.sequence(nodes, stack, args);
        self.depth -= 1;
        result
    }
    /// 公式串按语法节点拼合。相邻命令与字母之间只补防止词元粘连的空格。
    fn sequence(&mut self, nodes: &[Node], stack: &[&str], args: &[String]) -> Attempt<String> {
        static TRAILING: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\\[A-Za-z]+\n?$").unwrap());
        let mut previous: Option<&str> = None;
        let mut size = 0;
        let mut result = String::new();
        let mut ends_command = false;
        for n in nodes {
            let accent = previous.is_some_and(|s| VOCAB.accents.contains(s));
            let mut value = match &n.kind {
                NodeKind::Macro { macroname, .. } => {
                    if macroname == "limits"
                        && previous.is_some_and(|s| self.defs.macros.contains_key(s))
                    {
                        return Err(Preserve);
                    }
                    self.command(n, macroname, stack, args, accent)?
                }
                NodeKind::Comment { .. } if stack.is_empty() && !accent => {
                    n.latex_verbatim().to_owned()
                }
                NodeKind::Specials { specials_chars, .. } if !accent => {
                    let i = specials_chars
                        .strip_prefix('#')
                        .and_then(|v| v.parse::<usize>().ok())
                        .ok_or(Preserve)?;
                    args.get(i.saturating_sub(1)).ok_or(Preserve)?.clone()
                }
                NodeKind::Group { nodelist, .. } | NodeKind::Environment { nodelist, .. } => {
                    if n.environmentname().is_some_and(|s| {
                        !stack.is_empty() || !VOCAB.environments.contains(s.trim_end_matches('*'))
                    }) {
                        return Err(Preserve);
                    }
                    let mut text = n.latex_verbatim().to_owned();
                    if let (Some(first), Some(last)) = (nodelist.first(), nodelist.last()) {
                        let inner = self.render(nodelist, stack, args)?;
                        let range = first.pos - n.pos..last.pos + last.len - n.pos;
                        if text.get(range.clone()).is_none() {
                            return Err(Preserve);
                        }
                        text.replace_range(range, &inner)
                    }
                    text
                }
                NodeKind::Chars { chars }
                    if !chars.contains('#') && (stack.is_empty() || !chars.contains('&')) =>
                {
                    chars.clone()
                }
                _ => return Err(Preserve),
            };
            if !n.is_comment() {
                previous = n.macroname()
            }
            if value.is_empty() {
                continue;
            }
            if ends_command && value.starts_with(char::is_alphabetic) {
                value.insert(0, ' ')
            }
            let len = value.chars().count();
            size += len;
            if n.is_specials() {
                self.charge(len)?
            }
            if size > self.max_chars {
                return Err(Limit);
            }
            ends_command = TRAILING.is_match(&value);
            result.push_str(&value);
        }
        Ok(result)
    }
}
