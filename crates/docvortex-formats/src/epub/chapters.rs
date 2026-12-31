//! 先登记可见标题与脚注，再登记投影后的正文。书内目标只连接实际存在的块。
use super::*;
use crate::images;
use docvortex_common::content::spans::normalize_span_dicts;
use docvortex_schema::{LinkPolicy, sanitize_hyperlink_target as sanitize};
use package::Target;
use serde_json::Value;

struct Chapter {
    tree: Markup,
    css: Stylesheet,
    anchors: Anchors,
    path: String,
    svg: bool,
}
/// 顺序读取已归档的外部样式和内联样式，书内 URL 都相对于当前章节。
fn stylesheet(book: &mut Book<'_>, path: &str, tree: &Markup) -> Result<Stylesheet> {
    let mut css = Stylesheet::default();
    for id in tree.elements(ROOT) {
        let n = &tree[id];
        if name(n) == "link"
            && n.attr("rel").is_some_and(|s| {
                s.split_whitespace()
                    .any(|v| v.eq_ignore_ascii_case("stylesheet"))
            })
            && let Some((target, _)) = book.target(n.attr("href").unwrap_or(""), path)
            && let Some(data) = book.read(&target, false)?
        {
            let text = String::from_utf8_lossy(&data);
            css.add(text.strip_prefix('\u{feff}').unwrap_or(&text))
        } else if name(n) == "style" {
            css.add(&tree.raw_text(id))
        }
    }
    Ok(css)
}
impl Chapter {
    /// 非必需章节损坏时允许保留空页，加密或资源错误必须向外传播。
    fn new(book: &mut Book<'_>, path: &str, svg: bool) -> Result<Option<Self>> {
        let Some(data) = book.read(path, false)? else {
            return Ok(None);
        };
        let tree = match xml::chapter(&data, path, svg) {
            Ok(Some(tree)) => tree,
            Ok(None) => return Ok(None),
            Err(e) if e.format == Some(EpubParseError) => return Ok(None),
            Err(e) => return Err(e),
        };
        let css = stylesheet(book, path, &tree)?;
        let anchors = if svg {
            Anchors::default()
        } else {
            Anchors::new(&tree, ROOT, &css, path, true)
        };
        Ok(Some(Self {
            tree,
            css,
            anchors,
            path: path.into(),
            svg,
        }))
    }
    /// 注册本章节中所有真实可见、可回链的正文原始位置。
    fn register(
        &self,
        blocks: &mut [Value],
        sources: &HashMap<NodeId, usize>,
        registry: &mut Registry,
    ) {
        for id in self.tree.elements(ROOT) {
            let Some(fragment) = element_id(&self.tree[id]) else {
                continue;
            };
            let Some(&i) = sources.get(&id) else { continue };
            let key = (self.path.clone(), Some(fragment.to_owned()));
            if registry.targets.contains_key(&key) {
                continue;
            }
            let block = &mut blocks[i];
            let anchor = if let Some(s) = block["anchor"].as_str() {
                s.to_owned()
            } else {
                let s = canonical("epub", &self.path, &format!("text-{fragment}"));
                block["anchor"] = s.clone().into();
                s
            };
            registry.targets.insert(key, anchor);
        }
    }
    /// 书脊 SVG 和 XHTML 共用正文投影器，但只有文字章节生成回链。
    fn convert(&self, book: &mut Book<'_>, registry: &mut Registry) -> Result<Vec<Value>> {
        let mut context = Context {
            book,
            registry,
            chapter: self,
        };
        let mut projector = Projector::new(&self.tree, &self.css, &mut context);
        if self.svg {
            return projector.convert_svg(self.tree.child_elements(ROOT).next().unwrap_or(ROOT));
        }
        let Some(body) = self.tree.find(ROOT, "body") else {
            return Ok(vec![]);
        };
        projector.track = true;
        let mut blocks = projector.convert(body)?;
        let sources = projector.sources;
        self.register(&mut blocks, &sources, registry);
        Ok(blocks)
    }
}
#[derive(Default)]
struct Registry {
    targets: HashMap<Target, String>,
    labels: HashMap<String, String>,
    pending: HashMap<String, Target>,
}
impl Registry {
    /// 跨章跳转先查询明确标题与脚注，正文目标后续补登。
    fn add(&mut self, c: &Chapter) {
        self.labels.extend(c.anchors.labels.clone());
        if let Some(anchor) = &c.anchors.start {
            self.targets.insert((c.path.clone(), None), anchor.clone());
        }
        for (fragment, anchor) in &c.anchors.targets {
            self.targets
                .entry((c.path.clone(), Some(fragment.clone())))
                .or_insert_with(|| anchor.clone());
        }
    }
    /// 对已知有效成员暂存未决片段，失效成员不进入映射。
    fn link(&mut self, target: Target) -> String {
        if let Some(anchor) = self.targets.get(&target) {
            return format!("#{anchor}");
        }
        let key = format!("#epub-pending-{}", self.pending.len());
        self.pending.insert(key.clone(), target);
        key
    }
    /// 表格片段中的失效链接仅去除 a 标签，子文本和格式保持原位。
    fn table(&self, html: &str) -> String {
        let mut tree = Markup::parse_explicit(html);
        let links = tree
            .elements(ROOT)
            .filter(|&i| name(&tree[i]) == "a")
            .collect::<Vec<_>>();
        for id in links {
            if let Some(key) = tree[id].attr("href").and_then(|s| self.pending.get(s)) {
                if let Some(anchor) = self.targets.get(key) {
                    tree[id].attrs.insert("href".into(), format!("#{anchor}"));
                } else {
                    tree.unwrap_element(id)
                }
            }
        }
        tree.inner_html(ROOT)
    }
    /// 回填嵌套列表和行内链接，目标消失后合并相邻同样式文本。
    fn finish(&self, items: &mut Vec<Value>) -> Result<()> {
        let mut flat = false;
        let mut out = Vec::with_capacity(items.len());
        for mut item in std::mem::take(items) {
            if let Some(content) = item.get_mut("content").and_then(Value::as_array_mut) {
                self.finish(content)?
            } else if item["type"] == "table"
                && let Some(s) = item["content"]
                    .as_str()
                    .filter(|s| s.contains("#epub-pending-"))
            {
                item["content"] = self.table(s).into()
            }
            if item["type"] == "hyperlink"
                && let Some(target) = item["url"].as_str().and_then(|s| self.pending.get(s))
            {
                if let Some(anchor) = self.targets.get(target) {
                    item["url"] = format!("#{anchor}").into()
                } else {
                    if let Value::Array(children) = item["content"].take() {
                        out.extend(children)
                    }
                    flat = true;
                    continue;
                }
            }
            out.push(item)
        }
        *items = if flat {
            normalize_span_dicts(&out)?
        } else {
            out
        };
        Ok(())
    }
}
struct Context<'a, 'b> {
    book: &'a mut Book<'b>,
    registry: &'a mut Registry,
    chapter: &'a Chapter,
}
impl Resources for Context<'_, '_> {
    /// 未声明或签名错误的图片交给上层保留替代文字。
    fn image(&mut self, src: &str) -> Result<Option<Image>> {
        let Some((path, _)) = self.book.target(src, &self.chapter.path) else {
            return Ok(None);
        };
        let Some(mime) = self.book.image_type(&path).map(str::to_owned) else {
            return Ok(None);
        };
        let Some(data) = self.book.read(&path, true)? else {
            return Ok(None);
        };
        let uri = if mime == package::SVG {
            images::svg_uri(&data, None)
        } else {
            images::image_uri(&data, &mime)
        };
        Ok(uri.map(Image::Inline))
    }
    /// 允许的外部协议直接透传，内部相对引用交给整书注册表处理。
    fn link(&mut self, href: &str) -> Option<String> {
        if let Some(url) = sanitize(href, LinkPolicy::default()) {
            return Some(url.to_owned());
        }
        let normalized = sanitize(
            href,
            LinkPolicy {
                allowed_schemes: &[],
                allow_relative: true,
                allow_fragment: true,
                allow_root_relative: false,
            },
        )?;
        let target = self.book.target(normalized, &self.chapter.path)?;
        Some(self.registry.link(target))
    }
    /// 投影器只查询本章节的节点号。
    fn anchors(&self) -> &Anchors {
        &self.chapter.anchors
    }
    /// 目录标签可引用任一可见章节标题。
    fn label(&self, anchor: &str) -> Option<&str> {
        self.registry.labels.get(anchor).map(String::as_str)
    }
}
/// 先加载唯一章节和全书标题表，再依书脊顺序投影、回填并清除临时引用。
pub(super) fn convert(book: &mut Book<'_>) -> Result<RawPages> {
    let mut registry = Registry::default();
    let mut chapters = HashMap::new();
    let spine = std::mem::take(&mut book.spine);
    for key in spine.iter().flatten() {
        if !chapters.contains_key(key) {
            let chapter = Chapter::new(book, &key.0, key.1)?;
            if let Some(c) = &chapter {
                registry.add(c)
            }
            chapters.insert(key, chapter);
        }
    }
    if chapters.values().all(Option::is_none) {
        return Err(malformed("no selected spine content could be read"));
    }
    let mut pages = Vec::with_capacity(spine.len());
    for entry in &spine {
        if let Some(chapter) = entry.as_ref().and_then(|key| chapters[key].as_ref()) {
            let blocks = match chapter.convert(book, &mut registry) {
                Err(e) if matches!(e.format, Some(EpubEncryptedError | EpubResourceLimitError)) => {
                    return Err(e);
                }
                other => other.unwrap_or_default(),
            };
            pages.push(blocks)
        } else {
            pages.push(vec![])
        }
    }
    pages
        .into_iter()
        .map(|mut page| {
            if !registry.pending.is_empty() {
                registry.finish(&mut page)?
            }
            page.into_iter()
                .map(|b| match b {
                    Value::Object(m) => Ok(m),
                    _ => Err(malformed("invalid chapter block")),
                })
                .collect()
        })
        .collect()
}
