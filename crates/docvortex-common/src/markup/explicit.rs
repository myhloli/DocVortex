//! 保留 HTML 输入中显式的父子关系，供要求不补齐表格标签的旧版协议使用。
//! 分词、字符引用、原始文本和自闭合判定由 html5gum 处理。
use super::{Markup, MarkupNode, ROOT};
use html5gum::{DefaultEmitter, Token, Tokenizer};
use std::collections::HashMap;

impl Markup {
    /// 不执行浏览器的表格修复，未配对的结束标签直接忽略。
    pub fn parse_explicit(source: &str) -> Self {
        Self::parse_while(source, |_, _| true).unwrap()
    }

    /// 每个开始标签只访问一次。调用者能在确定需要保留源文时提前结束，避免展开整棵树。
    pub fn parse_while(source: &str, mut keep: impl FnMut(&Self, usize) -> bool) -> Option<Self> {
        let mut doc = Self {
            nodes: vec![MarkupNode {
                name: "#root".into(),
                ..Default::default()
            }],
        };
        let mut emitter = DefaultEmitter::<usize>::new_with_span();
        emitter.naively_switch_states(true);
        let mut parent = ROOT;
        let mut open = HashMap::<String, usize>::new();
        let mut preserve = 0usize;
        let string = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
        for token in Tokenizer::new_with_emitter(source, emitter).flatten() {
            match token {
                Token::StartTag(tag) => {
                    let name = string(&tag.name);
                    let mut node = MarkupNode {
                        name,
                        ..Default::default()
                    };
                    for (k, v) in tag.attributes {
                        let key = string(&k);
                        let mut value = string(&v);
                        if matches!(
                            key.as_str(),
                            "class" | "rel" | "headers" | "accesskey" | "accept-charset"
                        ) {
                            value = value.split_whitespace().collect::<Vec<_>>().join(" ")
                        }
                        node.attrs.insert(key, value);
                    }
                    let id = doc.append(parent, node);
                    if !keep(&doc, id) {
                        return None;
                    }
                    if !tag.self_closing && !doc[id].is_void() {
                        if matches!(doc[id].name.as_str(), "pre" | "textarea") {
                            preserve += 1
                        }
                        *open.entry(doc[id].name.clone()).or_default() += 1;
                        parent = id;
                    }
                }
                Token::EndTag(tag) => {
                    let name = string(&tag.name);
                    if !open.contains_key(&name) {
                        continue;
                    }
                    while parent != ROOT {
                        let closed = &doc[parent].name;
                        let count = open.get_mut(closed).unwrap();
                        *count -= 1;
                        if *count == 0 {
                            open.remove(closed);
                        }
                        if matches!(closed.as_str(), "pre" | "textarea") {
                            preserve -= 1
                        }
                        parent = doc[parent].parent.unwrap();
                        if *closed == name {
                            break;
                        }
                    }
                }
                Token::String(s) => {
                    let value = if preserve == 0 && s.iter().all(u8::is_ascii_whitespace) {
                        if s.contains(&b'\n') {
                            "\n".into()
                        } else {
                            " ".into()
                        }
                    } else {
                        string(&s)
                    };
                    if !value.is_empty() {
                        doc.append_text(parent, value);
                    }
                }
                Token::Doctype(d) => {
                    let value = source
                        .get(d.span.start..d.span.end)
                        .and_then(|s| s.get(9..s.len().saturating_sub(1)))
                        .map(str::trim)
                        .map(str::to_owned)
                        .unwrap_or_else(|| string(&d.name));
                    doc.append(
                        parent,
                        MarkupNode {
                            name: "#doctype".into(),
                            value,
                            ..Default::default()
                        },
                    );
                }
                Token::Comment(s) => {
                    doc.append(
                        parent,
                        MarkupNode {
                            name: "#comment".into(),
                            value: string(&s),
                            ..Default::default()
                        },
                    );
                }
                _ => {}
            }
        }
        Some(doc)
    }
}
