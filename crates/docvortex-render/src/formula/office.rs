//! 将部分合法但依赖 Office 默认值的结构显式化，支持旧版 OMML 读端。
use super::{FormulaResult, Token, arguments, tokens};
use crate::xml::escape;

/// 无上下限的大算符应作为一个普通数学符号。保留被积式内部结构，避免生成空上下限。
pub(super) fn explicit(xml: String, source: &str) -> FormulaResult<String> {
    const NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";
    let doc = roxmltree::Document::parse(&xml).map_err(|e| e.to_string())?;
    let mut edits = vec![];
    let mut monospace = std::collections::HashSet::new();
    let mut regular = std::collections::HashSet::new();
    // 无法从输出区分两个相同文本的样式时保留既有字形，不推断来源。
    if source.contains(r"\texttt") {
        for (token, r) in tokens(source) {
            if !matches!(token, Token::CommandName(_)) {
                continue;
            }
            let cmd = &source[r.clone()];
            if (cmd.starts_with(r"\text") || cmd == r"\mbox")
                && let Some([text]) = arguments(source, r.end)
            {
                let set = if cmd == r"\texttt" {
                    &mut monospace
                } else {
                    &mut regular
                };
                set.insert(&source[text]);
            }
        }
    }
    let spacers = source.matches(r"\;").count();
    let empty_space = spacers > 0
        && !source.contains('\u{2005}')
        && xml.matches("<m:t>\u{2005}</m:t>").count() == spacers;
    for node in doc.descendants().filter(|n| n.is_element()) {
        let child = |name: &str| node.children().find(|c| c.has_tag_name((NS, name)));
        if node.has_tag_name((NS, "r")) {
            if let Some(t) = child("t")
                && let Some(text) = t.text()
            {
                if empty_space && text == "\u{2005}" {
                    edits.push((t.range(), "<m:t/>".to_owned()));
                } else if monospace.contains(text)
                    && !regular.contains(text)
                    && let Some(pr) = child("rPr")
                    && let Some(nor) = pr.children().find(|v| v.has_tag_name((NS, "nor")))
                {
                    edits.push((
                        nor.range(),
                        r#"<m:scr m:val="monospace"/><m:sty m:val="p"/>"#.to_owned(),
                    ));
                }
            }
            continue;
        }
        // 与 Word 的读回公式保持相同的上限结构，嵌套正文仍由树的原始范围写出。
        if matches!(node.tag_name().name(), "bar" | "acc")
            && let Some(body) = child("e")
        {
            let key = child("accPr")
                .or_else(|| child("barPr"))
                .and_then(|v| v.first_element_child())
                .and_then(|v| v.attribute((NS, "val")));
            let mark = match key {
                Some("top") if source.contains(r"\overline") => "―",
                Some("̂") if source.contains(r"\hat") => "^",
                Some("̃") if source.contains(r"\tilde") => "~",
                _ => continue,
            };
            edits.push((
                node.range().start..body.range().start,
                "<m:limUpp>".to_owned(),
            ));
            edits.push((body.range().end..node.range().end,format!(r#"<m:lim><m:r><m:rPr><m:sty m:val="p"/></m:rPr><m:t>{mark}</m:t></m:r></m:lim></m:limUpp>"#)));
            continue;
        }
        if node.has_tag_name((NS, "d")) && child("dPr").is_none() {
            if let Some(first) = node.first_element_child() {
                let pos = first.range().start;
                edits.push((
                    pos..pos,
                    r#"<m:dPr><m:begChr m:val="("/><m:endChr m:val=")"/></m:dPr>"#.to_owned(),
                ));
            }
            continue;
        }
        if !node.has_tag_name((NS, "nary")) {
            continue;
        }
        let (Some(pr), Some(sub), Some(sup), Some(body)) =
            (child("naryPr"), child("sub"), child("sup"), child("e"))
        else {
            continue;
        };
        let hidden = |s: &str| {
            pr.children()
                .any(|c| c.has_tag_name((NS, s)) && c.attribute((NS, "val")) == Some("1"))
        };
        if !hidden("subHide") || !hidden("supHide") || sub.has_children() || sup.has_children() {
            continue;
        }
        let chr = pr
            .children()
            .find(|n| n.has_tag_name((NS, "chr")))
            .and_then(|n| n.attribute((NS, "val")))
            .unwrap_or("∫");
        let run = format!(
            r#"<m:r><m:rPr><m:sty m:val="p"/></m:rPr><m:t>{}</m:t></m:r>"#,
            escape(chr, false)
        );
        let r = node.range();
        if let (Some(first), Some(last)) = (body.first_child(), body.last_child()) {
            edits.push((r.start..first.range().start, run));
            edits.push((last.range().end..r.end, String::new()));
        } else {
            edits.push((r, run))
        }
    }
    if edits.is_empty() {
        return Ok(xml);
    }
    edits.sort_by_key(|(r, _)| (r.start, r.end));
    let mut out = String::with_capacity(xml.len());
    let mut from = 0;
    for (r, content) in edits {
        out.push_str(&xml[from..r.start]);
        out.push_str(&content);
        from = r.end;
    }
    out.push_str(&xml[from..]);
    Ok(out)
}
