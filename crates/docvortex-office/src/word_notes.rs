//! Word 脚注和批注共用的可见引用编号。顺序跟随最终阅读顺序，未输出的标记不会消耗编号。
use docvortex_common::content::spans::{append_hyperlink_span, append_text_span, text_spans};
use docvortex_schema::InlineStyle;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::LazyLock,
};

#[derive(Clone, Debug, Default)]
pub struct Comment {
    pub author: String,
    pub text: String,
    pub parent: Option<i64>,
}
#[derive(Clone, Debug)]
pub struct Marker {
    pub url: String,
    pub label: String,
}
enum Note {
    Foot(String),
    Thread(Vec<Comment>),
}
#[derive(Default)]
pub struct Notes {
    threads: HashMap<i64, Vec<Comment>>,
    reserved: HashSet<String>,
    pending: HashMap<String, Note>,
    requested: [usize; 2],
    emitted: [usize; 2],
}
impl Notes {
    /// 合并嵌套回复，遇到无父或循环关系时保留独立批注，禁止错误挂接。
    pub fn load(&mut self, input: IndexMap<i64, Comment>) {
        let mut roots = HashMap::new();
        for &id in input.keys() {
            let mut path = HashSet::new();
            let mut current = id;
            while !roots.contains_key(&current) {
                if !path.insert(current) {
                    for &k in &path {
                        roots.insert(k, k);
                    }
                    break;
                }
                let Some(parent) = input[&current].parent.filter(|p| input.contains_key(p)) else {
                    break;
                };
                current = parent;
            }
            let root = roots.get(&current).copied().unwrap_or(current);
            for k in path {
                roots.entry(k).or_insert(root);
            }
        }
        for (id, item) in input {
            if item.text.is_empty() {
                continue;
            }
            let key = roots[&id];
            let thread = self.threads.entry(key).or_default();
            if key == id {
                thread.insert(0, item)
            } else {
                thread.push(item)
            }
        }
    }
    /// 给已有书签和链接预留名称，避免新生成的标记改变目标。
    pub fn reserve(&mut self, name: &str) {
        self.reserved.insert(name.trim().to_owned());
    }
    /// 使用最小可用数字后缀消解名称冲突。
    fn anchor(&mut self, key: String) -> String {
        let mut name = key.clone();
        let mut n = 1;
        while !self.reserved.insert(name.clone()) {
            n += 1;
            name = format!("{key}-{n}")
        }
        name
    }
    /// 在分页和过滤之前生成内部临时链接，序号在最终遍历时重排。
    fn pending(&mut self, note: Note) -> Marker {
        let (index, prefix, tag) = if matches!(note, Note::Foot(_)) {
            (0, "footnote", "")
        } else {
            (1, "word-comment", "C")
        };
        self.requested[index] += 1;
        let n = self.requested[index];
        let url = format!("#{}", self.anchor(format!("{prefix}-pending-{n}")));
        self.pending.insert(url.clone(), note);
        Marker {
            url,
            label: format!("[{tag}{n}]"),
        }
    }
    /// 一个批注线程只允许首个可见引用消耗。
    pub fn reference(&mut self, id: i64) -> Option<Marker> {
        let thread = self.threads.remove(&id)?;
        Some(self.pending(Note::Thread(thread)))
    }
    /// 注册有正文的脚注。
    pub fn footnote(&mut self, text: String) -> Marker {
        self.pending(Note::Foot(text))
    }
    /// 内部链接不可被外围域或链接吞掉。
    pub fn is_reference(&self, url: &str) -> bool {
        self.pending.contains_key(url)
    }
    /// 按最终所在页创建脚注内容；列表、目录及表格没有独立反向锚点。
    fn bind(
        &mut self,
        url: &str,
        anchor: Option<&mut String>,
        end: &mut [Vec<Value>; 2],
    ) -> Option<Marker> {
        let note = self.pending.remove(url)?;
        let (index, prefix, tag) = if matches!(note, Note::Foot(_)) {
            (0, "footnote", "")
        } else {
            (1, "word-comment", "C")
        };
        self.emitted[index] += 1;
        let number = self.emitted[index];
        let dest = self.anchor(format!("{prefix}-{number}"));
        let label = format!("[{tag}{number}]");
        let target = anchor.and_then(|a| {
            if a.is_empty() {
                *a = self.anchor(format!("{prefix}-ref-{number}"))
            }
            let url = format!("#{a}");
            crate::rich::target(&url).map(str::to_owned)
        });
        let mut spans = vec![];
        append_hyperlink_span(&mut spans, text_spans(&label, &[]), target.as_deref());
        match note {
            Note::Foot(text) => append_text_span(&mut spans, &format!(" {text}"), &[]),
            Note::Thread(group) => {
                for (i, item) in group.iter().enumerate() {
                    append_text_span(&mut spans, if i == 0 { " " } else { "\n" }, &[]);
                    if !item.author.is_empty() {
                        append_text_span(&mut spans, &item.author, &[InlineStyle::Bold]);
                        append_text_span(&mut spans, "\u{3000}", &[])
                    }
                    append_text_span(&mut spans, &item.text, &[])
                }
            }
        }
        end[index].push(json!({"type":"page_footnote","anchor":dest,"content":spans}));
        Some(Marker {
            url: format!("#{dest}"),
            label,
        })
    }
    /// 仅遍历本模块生成的结构化块和表格锚点，保留其它属性与完整单元格内容。
    fn visit(&mut self, block: &mut Value, end: &mut [Vec<Value>; 2], reserve: bool, top: bool) {
        static TABLE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r#"<a href="(#(?:word-comment|footnote)-[^"]+)">(?:<sup>\[C?[0-9]+\]</sup></a>)?"#,
            )
            .unwrap()
        });
        let t = block["type"].as_str().unwrap_or_default();
        let allow = top && matches!(t, "text" | "paragraph_title" | "doc_title" | "caption");
        let mut anchor = block["anchor"].as_str().unwrap_or_default().to_owned();
        if t == "table" {
            if let Some(html) = block["content"].as_str()
                && html.contains("href=\"#")
            {
                if reserve {
                    for m in TABLE.captures_iter(html) {
                        self.reserve(&m[1][1..])
                    }
                } else {
                    let updated = TABLE.replace_all(html, |m: &regex::Captures<'_>| {
                        self.bind(&m[1], None, end).map_or_else(
                            || m[0].to_owned(),
                            |v| format!("<a href=\"{}\"><sup>{}</sup></a>", v.url, v.label),
                        )
                    });
                    if let std::borrow::Cow::Owned(s) = updated {
                        block["content"] = Value::String(s)
                    }
                }
            }
            return;
        }
        let list = matches!(t, "list" | "index");
        if let Some(Value::Array(items)) = block.get_mut("content") {
            for child in items {
                if list {
                    self.visit(child, end, reserve, false);
                    continue;
                }
                if child["type"] != "hyperlink" {
                    continue;
                }
                let Some(url) = child["url"].as_str() else {
                    continue;
                };
                if reserve {
                    if let Some(key) = url.strip_prefix('#') {
                        self.reserve(key)
                    }
                } else if let Some(mark) = self.bind(url, allow.then_some(&mut anchor), end) {
                    child["url"] = Value::String(mark.url);
                    child["content"] =
                        Value::Array(text_spans(&mark.label, &[InlineStyle::Superscript]));
                }
            }
        }
        if !anchor.is_empty() {
            block["anchor"] = Value::String(anchor)
        }
    }
    /// 全局预留后按页追加脚注和批注，分开编号并保持两者的固定顺序。
    pub fn append(&mut self, pages: &mut [Vec<Value>]) {
        if self.pending.is_empty() {
            return;
        }
        for page in pages.iter_mut() {
            for b in page {
                self.visit(b, &mut Default::default(), true, true)
            }
        }
        for page in pages {
            let mut end = Default::default();
            for b in page.iter_mut() {
                self.visit(b, &mut end, false, true)
            }
            page.extend(end.into_iter().flatten())
        }
    }
}
