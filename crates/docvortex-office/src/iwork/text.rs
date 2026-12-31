//! 在 UTF-16 事件边界合并字符与段落样式。脚注随逻辑页落在正文之后。
use super::*;
use crate::rich::{self, Segment};
use docvortex_schema::InlineStyle as S;
use regex::Regex;
use std::sync::LazyLock;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Story {
    Body,
    Shape(usize),
    Auxiliary,
}
const FIELDS: [&str; 8] = [
    "paragraph",
    "depth",
    "list",
    "character",
    "link",
    "deleted",
    "attachments",
    "notes",
];

#[derive(Default)]
struct Style<'a> {
    chain: Vec<&'a Value>,
}
impl<'a> Style<'a> {
    /// 按最先声明的字段优先处理继承链，循环或极长链在固定深度处停止。
    fn resolve(styles: &'a Value, mut id: Option<u64>) -> Self {
        let mut chain = Vec::new();
        for _ in 0..16 {
            let Some(style) = id.and_then(|x| styles.get(x.to_string())) else {
                break;
            };
            chain.push(style);
            id = style["parent"].as_u64();
        }
        Self { chain }
    }
    /// 显式的零值可以取消来自上级样式的粗体或斜体。
    fn property(&self, key: &str) -> Option<&'a Value> {
        self.chain.iter().find_map(|s| s.get(key))
    }
    /// 字符级样式覆盖段落值，脚标状态互斥。
    fn flags(&self, character: &Style<'_>) -> Vec<S> {
        let value = |key: &str| {
            character
                .property(key)
                .or_else(|| self.property(key))
                .and_then(Value::as_u64)
                .unwrap_or_default()
        };
        let mut flags = vec![];
        for (field, s) in [
            ("bold", S::Bold),
            ("italic", S::Italic),
            ("underline", S::Underline),
            ("strikethrough", S::Strikethrough),
        ] {
            if value(field) != 0 {
                flags.push(s)
            }
        }
        match value("script") {
            1 => flags.push(S::Superscript),
            2 => flags.push(S::Subscript),
            _ => (),
        }
        flags
    }
}
#[derive(Default)]
struct Flow<'a> {
    parts: Vec<Segment>,
    paragraph: Style<'a>,
    depth: u64,
    label: u64,
}
impl Flow<'_> {
    /// 清除控制符及附件标志，单行软换行保留在文本内。
    fn append(&mut self, fragment: &str, flags: &[S], url: Option<&str>) {
        let clean: String = fragment
            .chars()
            .filter(|c| !matches!(c,'\0'..='\x08'|'\x0b'..='\x1f'|'\u{fffc}'))
            .map(|c| if c == '\u{2028}' { '\n' } else { c })
            .collect();
        if !clean.is_empty() {
            self.parts.push(Segment::new(clean, flags.to_vec(), url))
        }
    }
    /// 依段落样式生成标题或正文，连续的文档标题通过独立空格连接。
    fn flush(&mut self, page: &mut Blocks) {
        if self.parts.is_empty() {
            return;
        }
        let content = rich::spans(std::mem::take(&mut self.parts), true);
        if content.is_empty() {
            return;
        }
        let name = self
            .paragraph
            .property("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_lowercase();
        let name = name.rsplit("paragraphstyle-").next().unwrap_or("");
        static HEADING: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^heading\s*([1-5]?)$").unwrap());
        if name == "title" {
            if let Some(spans) = page
                .last_mut()
                .filter(|b| b["type"] == "doc_title")
                .and_then(|b| b["content"].as_array_mut())
            {
                spans.extend(text_spans(" ", &[]));
                spans.extend(content);
            } else {
                page.push(json!({"type":"doc_title","level":1,"content":content}))
            }
        } else if let Some(level) = HEADING
            .captures(name)
            .map(|m| m[1].parse::<u8>().unwrap_or(1) + 1)
            .or_else(|| (name == "chapter").then_some(2))
        {
            page.push(json!({"type":"paragraph_title","level":level,"content":content}))
        } else {
            let text = json!({"type":"text","content":content});
            if !matches!(self.label, 2 | 3) {
                page.push(text);
                return;
            }
            let attr = if self.label == 3 {
                "ordered"
            } else {
                "unordered"
            };
            let mut items = page;
            while items.last().is_some_and(|b| {
                b["type"] == "list" && b["ilevel"].as_u64().is_some_and(|v| v < self.depth)
            }) {
                items = items.last_mut().unwrap()["content"].as_array_mut().unwrap()
            }
            if !items.last().is_some_and(|b| {
                b["type"] == "list" && b["attribute"] == attr && b["ilevel"] == self.depth
            }) {
                items.push(json!({"type":"list","attribute":attr,"ilevel":self.depth,"content":[]}))
            }
            items.last_mut().unwrap()["content"]
                .as_array_mut()
                .unwrap()
                .push(text)
        }
    }
}
/// 原始偏移按 UTF-16 单元计数。跳过代理对内部的偏移，不允许从半个字符起切片。
fn events(storage: &Value, raw: &[u16], role: Story) -> BTreeMap<usize, Vec<(usize, Option<u64>)>> {
    let mut changes = BTreeMap::new();
    changes.insert(0, vec![]);
    for (field, key) in FIELDS.into_iter().enumerate() {
        if key == "list" && role == Story::Auxiliary {
            continue;
        }
        for item in values(&storage[key]) {
            let Some(i) = item[0].as_u64().map(|v| v as usize) else {
                continue;
            };
            let value = item[1].as_u64();
            if i >= raw.len()
                || (0xdc00..=0xdfff).contains(&raw[i])
                || field <= 2 && value.is_none()
            {
                continue;
            }
            changes.entry(i).or_default().push((field, value))
        }
    }
    changes
}
impl Canvas<'_, '_> {
    /// 逐边界处理删除、附件、脚注和换页，文本框的多页内容由外层按需展平。
    pub(super) fn story(&mut self, storage: &Value, role: Story) -> Result<Pages> {
        let raw: Vec<_> = string(&storage["text"]).encode_utf16().collect();
        let text = &self.index["text"];
        let styles = &text["styles"];
        let mut state = [None; 8];
        let mut changes = events(storage, &raw, role).into_iter().peekable();
        let mut pages = vec![];
        let mut page = vec![];
        let mut notes = vec![];
        let mut flow = Flow::default();
        while let Some((start, fields)) = changes.next() {
            let end = changes.peek().map_or(raw.len(), |v| v.0);
            let mut current = [None; 8];
            for (idx, v) in fields {
                state[idx] = v;
                current[idx] = v
            }
            // 最终段落提交时读取当前列表状态。即使末尾文字已被修订删除，层级和编号事件仍然生效。
            flow.depth = state[1].unwrap_or_default();
            flow.label = Style::resolve(styles, state[2])
                .property("labels")
                .and_then(|ls| ls.get(flow.depth as usize))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if state[5].unwrap_or(0) != 0 {
                continue;
            }
            let value = String::from_utf16(&raw[start..end])
                .map_err(|_| failed("Invalid iWork text boundary"))?;
            flow.paragraph = Style::resolve(styles, state[0]);
            let flags = flow.paragraph.flags(&Style::resolve(styles, state[3]));
            let url = state[4].and_then(|id| text["links"][id.to_string()].as_str());
            if role != Story::Auxiliary
                && value.starts_with('\u{fffc}')
                && let Some(id) = current[6].filter(|id| *id != 0)
            {
                flow.flush(&mut page);
                page.extend(if let Story::Shape(depth) = role {
                    self.emit(id, depth)?
                } else {
                    self.inline_object(id)?
                })
            }
            if role == Story::Body
                && value.starts_with('\x0e')
                && let Some(id) = current[7].filter(|id| *id != 0)
            {
                notes.extend(self.footnote(id)?)
            }
            let mut offset = 0;
            for (pos, br) in value.match_indices(['\n', '\r', '\x04', '\x05', '\x0c', '\u{2029}']) {
                flow.append(&value[offset..pos], &flags, url);
                flow.flush(&mut page);
                if matches!(br, "\x04" | "\x0c") {
                    if pages.len() + 1 >= MAX_PAGES {
                        return Err(limit("iWork text exceeds the logical page limit"));
                    }
                    page.append(&mut notes);
                    pages.push(std::mem::take(&mut page))
                }
                offset = pos + br.len()
            }
            flow.append(&value[offset..], &flags, url);
        }
        flow.flush(&mut page);
        page.append(&mut notes);
        pages.push(page);
        Ok(pages)
    }
}
