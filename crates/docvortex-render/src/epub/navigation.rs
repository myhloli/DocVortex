//! 预先分配书籍唯一 ID，目录和正文共用完全相同的片段跳转目标。
use crate::{
    fragments::strip_index_page_tail,
    markdown::assets::quote,
    xml::{Element, normalize},
};
use docvortex_common::unicode::{is_alpha, is_numeric, is_space};
use docvortex_schema::{
    Block,
    BlockType::{self, *},
    MiddleJson, inline_text,
};
use percent_encoding::percent_decode_str;
use std::collections::{HashMap, HashSet};

pub(super) struct Item {
    pub title: String,
    pub href: String,
    pub children: Vec<Self>,
}
impl Item {
    /// 从包根的导航文件定位唯一正文资源。
    fn new(title: &str, id: &str) -> Self {
        Self {
            title: title.into(),
            href: format!("text/content.xhtml#{}", quote(id, b"")),
            children: vec![],
        }
    }
}
#[derive(Default)]
pub(super) struct Anchors {
    blocks: HashMap<(usize, usize, BlockType), String>,
    targets: HashMap<String, String>,
    notes: HashSet<String>,
    annotations: HashMap<String, String>,
    headings: Vec<(u8, String, String)>,
}
/// 读取原始锚点，片段大小写敏感。
fn key(block: &Block) -> &str {
    block
        .anchor
        .as_deref()
        .unwrap_or_default()
        .trim_matches(is_space)
}
/// 对连续非法字符和空白分别折叠；保留中文、数字及允许的标点。
fn safe_id(input: &str) -> String {
    let mut result = String::new();
    let mut last = 0;
    for c in normalize(input).trim_matches(is_space).chars() {
        let kind = if is_space(c) {
            1
        } else if is_alpha(c) || is_numeric(c) || "_.:-".contains(c) {
            0
        } else {
            2
        };
        if kind == 0 {
            result.push(c)
        } else if kind != last {
            result.push('-')
        }
        last = kind;
    }
    result.trim_matches('-').to_string()
}
/// 安全化后重名时添加递增序号，不占用正文的保留 ID。
fn allocate(value: &str, fallback: String, used: &mut HashSet<String>) -> String {
    let mut base = safe_id(value);
    if base.is_empty() {
        base = fallback
    }
    if used.insert(base.clone()) {
        return base;
    }
    for n in 2usize.. {
        let candidate = format!("{base}-{n}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}
impl Anchors {
    /// 标题、可见文字、脚注和视觉说明按原始页序登记；重复键指向首个有效目标。
    pub fn new(doc: &MiddleJson) -> Self {
        let mut out = Self::default();
        let mut used = HashSet::from(["content-start".to_string()]);
        let mut texts = 0;
        for page in &doc.pages {
            for b in &page.blocks {
                if b.kind.is_visual() {
                    for c in b.children().iter().filter(|c| !c.kind.is_body()) {
                        let key = key(c);
                        if !key.is_empty()
                            && !out.targets.contains_key(key)
                            && !inline_text(c.spans()).trim_matches(is_space).is_empty()
                        {
                            let target = allocate(key, "annotation".into(), &mut used);
                            out.targets.insert(key.into(), target.clone());
                            out.annotations.insert(key.into(), target);
                        }
                    }
                    continue;
                }
                let key = key(b);
                if !matches!(b.kind, Text | DocTitle | ParagraphTitle | PageFootnote)
                    || b.kind == Text && key.is_empty()
                {
                    continue;
                }
                let text = inline_text(b.spans());
                let visible = text.trim_matches(is_space);
                if visible.is_empty() {
                    continue;
                }
                let id = match b.kind {
                    Text => {
                        texts += 1;
                        allocate(key, format!("text-{texts}"), &mut used)
                    }
                    PageFootnote => {
                        let id =
                            allocate(key, format!("footnote-{}", out.notes.len() + 1), &mut used);
                        out.notes.insert(id.clone());
                        id
                    }
                    _ => {
                        let id = allocate(
                            key,
                            format!("heading-{}", out.headings.len() + 1),
                            &mut used,
                        );
                        out.headings
                            .push((b.level.unwrap_or(1), visible.into(), id.clone()));
                        id
                    }
                };
                if let Some(idx) = b.index {
                    out.blocks.insert((page.page_idx, idx, b.kind), id.clone());
                }
                if !key.is_empty() {
                    out.targets.entry(key.into()).or_insert(id);
                }
            }
        }
        out
    }
    /// 仅首个可见说明可取走已登记的目标 ID。
    pub fn annotation(&mut self, b: &Block) -> Option<String> {
        self.annotations.remove(key(b))
    }
    /// 使用原始页号、块号和类型关联重排后的块。
    pub fn block(&self, page: usize, b: &Block) -> Option<&str> {
        self.blocks
            .get(&(page, b.index?, b.kind))
            .map(String::as_str)
    }
    /// 查找目录项对应的正文锚点。
    pub fn target(&self, b: &Block) -> Option<&str> {
        self.targets.get(key(b)).map(String::as_str)
    }
    /// 只生成安全外链和文档中确实存在的内部跳转。脚注引用携带阅读器约定的语义。
    pub fn link(&self, url: &str, title: Option<&str>) -> Option<Element> {
        let normalized = normalize(url);
        let s = normalized.trim_matches(is_space);
        let mut note = false;
        let href = if let Some(hash) = s.strip_prefix('#') {
            let name = percent_decode_str(hash).decode_utf8_lossy();
            let id = self.targets.get(name.trim_matches(is_space))?;
            note = self.notes.contains(id);
            format!("#{}", quote(id, b""))
        } else {
            let parsed = url::Url::parse(s).ok()?;
            let (_, rest) = s.split_once(':')?;
            match parsed.scheme() {
                "http" | "https" => {
                    let host = rest.strip_prefix("//")?.split(['/', '?', '#']).next()?;
                    if host.is_empty()
                        || host.contains('@')
                        || parsed.host().is_none()
                        || !parsed.username().is_empty()
                        || parsed.password().is_some()
                    {
                        return None;
                    }
                }
                "mailto" | "tel" if !parsed.path().is_empty() => {}
                _ => return None,
            }
            quote(s, b"/:#?&=%@+~,;!$'*-._")
        };
        let mut link = Element::new("a").attr("href", href);
        if let Some(text) = title.filter(|s| !s.is_empty()) {
            link.set("title", text)
        }
        if note {
            link.set("epub:type", "noteref");
            link.set("role", "doc-noteref")
        }
        Some(link)
    }
    /// 保留原始目录层次，无法跳转的单项不进入阅读器导航。
    fn index(&self, b: &Block) -> Vec<Item> {
        let mut items = Vec::<Item>::new();
        let mut last: Option<usize> = None;
        for child in b.children() {
            if child.kind == Index {
                let nested = self.index(child);
                if let Some(i) = last {
                    items[i].children.extend(nested)
                } else {
                    items.extend(nested)
                }
            } else if let Some(id) = self.target(child) {
                let value = inline_text(&strip_index_page_tail(child.spans()));
                let title = value.trim_matches(is_space);
                if !title.is_empty() {
                    last = Some(items.len());
                    items.push(Item::new(title, id))
                }
            }
        }
        items
    }
    /// 首选第一个有效目录，否则按标题层级建树，空文档仍提供正文章节。
    pub fn navigation(&self, doc: &MiddleJson, title: &str) -> Vec<Item> {
        for b in doc
            .pages
            .iter()
            .flat_map(|p| &p.blocks)
            .filter(|b| b.kind == Index)
        {
            let items = self.index(b);
            if !items.is_empty() {
                return items;
            }
        }
        if self.headings.is_empty() {
            return vec![Item::new(title, "content-start")];
        }
        let mut levels = Vec::new();
        let mut items = Vec::<Item>::new();
        for (level, label, id) in &self.headings {
            while levels.last().is_some_and(|l| l >= level) {
                levels.pop();
            }
            let mut current = &mut items;
            for _ in &levels {
                current = &mut current.last_mut().unwrap().children
            }
            current.push(Item::new(label, id));
            levels.push(*level);
        }
        items
    }
}
