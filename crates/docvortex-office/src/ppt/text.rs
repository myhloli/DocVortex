//! 解析幻灯片、母版和备注中的文本、超链接及列表。
use super::*;
use crate::{
    rich::{self, Segment},
    slides::{Bullet, Lists},
};
use docvortex_common::unicode;
use docvortex_schema::{LinkPolicy, sanitize_hyperlink_target};
use styles::{Level, Runs};
pub(super) type Links = HashMap<u32, String>;
pub(super) type Master = HashMap<u32, Vec<Level>>;
#[derive(Clone)]
pub(super) struct Paragraph {
    runs: Vec<Segment>,
    depth: usize,
    bullet: Option<Bullet>,
    slot: usize,
}
#[derive(Clone)]
pub(super) struct Content {
    pub kind: u32,
    pub paragraphs: Vec<Paragraph>,
}
/// 旧演示文稿只允许网页和邮件目标。
pub fn links(doc: Record<'_>, b: &mut Budget) -> Result<Links> {
    let mut map = Links::new();
    let mut iter = Records::ppt(doc);
    while let Some(node) = iter.next(b)? {
        if node.kind != 4055 || node.version != 15 {
            continue;
        }
        let (mut id, mut target) = (None, None);
        for v in children(node, b)? {
            match v.kind {
                4051 => id = v.data.le32(0),
                4026 => target = Some(wide(v.data)),
                _ => (),
            }
        }
        let policy = LinkPolicy {
            allowed_schemes: &["http", "https", "mailto"],
            ..Default::default()
        };
        if let (Some(id), Some(url)) = (
            id,
            target
                .as_deref()
                .and_then(|s| sanitize_hyperlink_target(s, policy)),
        ) {
            map.insert(id, url.into());
        }
    }
    Ok(map)
}
/// 从母版记录取得各文本用途的默认样式。
fn master(record: Record<'_>, b: &mut Budget) -> Result<Master> {
    let mut result = Master::new();
    let mut items = Records::ppt(record);
    while let Some(v) = items.next(b)? {
        if v.kind == 4003 {
            result
                .entry(u32::from(v.instance))
                .or_insert_with(|| styles::levels(v.data, v.instance));
        }
    }
    Ok(result)
}
/// 按目录出现顺序记录母版，损坏目录从文档根回收第一个母版。
pub fn masters(layout: &Persist<'_>, b: &mut Budget) -> Result<IndexMap<u32, Master>> {
    let mut result = IndexMap::new();
    for &(id, key) in &layout.entries[1] {
        if let Some(r) = layout.get(id, b)?.filter(|v| matches!(v.kind, 1016 | 1006)) {
            result.entry(key).or_insert(master(r, b)?);
        }
    }
    if result.is_empty() {
        let mut roots = Records::new(layout.data);
        while let Some(r) = roots.next(b)? {
            if r.kind == 1016 {
                result.entry(0).or_insert(master(r, b)?);
            }
        }
    }
    Ok(result)
}
/// 将交互记录配对到 UTF-16 区间，缺少目标时保留普通文字。
fn ranges<'a>(
    items: &[Record<'_>],
    links: &'a Links,
    b: &mut Budget,
) -> Result<Vec<(usize, usize, &'a str)>> {
    let mut pending = None;
    let mut out = vec![];
    let mut consume = |v: Record<'_>| {
        if v.kind == 4083 {
            pending = v.data.le32(4)
        } else if v.kind == 4063
            && let Some(url) = pending.take().and_then(|id| links.get(&id))
            && let Some(start) = v.data.le32(0)
            && let Some(end) = v.data.le32(4).filter(|e| *e > start)
        {
            out.push((start as usize, end as usize, url.as_str()))
        }
    };
    for &v in items {
        consume(v);
        let mut it = Records::ppt(v);
        while let Some(child) = it.next(b)? {
            consume(child)
        }
    }
    Ok(out)
}
/// 输入段落以回车分隔，软换行输出为空格，样式偏移仍按原 UTF-16 流推进。
fn paragraphs(
    s: &str,
    styles: Runs,
    levels: &[Level],
    links: &[(usize, usize, &str)],
) -> Vec<Paragraph> {
    let mut out = vec![];
    let mut offset = 0;
    for part in s.split('\r') {
        let (depth, bullet, slot) = styles.list(offset, levels);
        let mut runs = Vec::<Segment>::new();
        for c in part.chars() {
            let at = offset;
            offset += c.len_utf16();
            let c = match c {
                '\n' | '\u{b}' => ' ',
                '\t' => c,
                _ if unicode::category(c).starts_with('C') => continue,
                _ => c,
            };
            let link = links
                .iter()
                .find(|(a, e, _)| *a <= at && at < *e)
                .map(|p| p.2);
            let mut style = styles.resolve(at, levels, link.is_some());
            style.sort_unstable();
            if let Some(last) = runs.last_mut()
                && last.styles == style
                && last.link.as_deref() == link
            {
                last.text.push(c)
            } else {
                runs.push(Segment::new(c.to_string(), style, link))
            }
        }
        offset += 1;
        if runs
            .iter()
            .any(|v| !v.text.trim_matches(unicode::is_space).is_empty())
        {
            out.push(Paragraph {
                runs,
                depth,
                bullet: bullet.then_some(Bullet {
                    level: depth,
                    ..Default::default()
                }),
                slot,
            })
        }
    }
    out
}
/// 只把相邻文本原子间的样式和交互信息归入当前文本。
pub fn contents(
    items: &[Record<'_>],
    master: &Master,
    links: &Links,
    b: &mut Budget,
) -> Result<Vec<Content>> {
    let mut kind = 4;
    let mut result = vec![];
    for (i, r) in items.iter().enumerate() {
        let s = match r.kind {
            3999 => {
                kind = r.data.le32(0).filter(|v| *v != 0).unwrap_or(4);
                continue;
            }
            4000 => wide(r.data),
            4008 => binary::decode(r.data, 1252)
                .trim_end_matches('\0')
                .to_owned(),
            _ => continue,
        };
        let tail = &items[i + 1..];
        let end = tail
            .iter()
            .position(|v| matches!(v.kind, 4000 | 4008 | 1011))
            .unwrap_or(tail.len());
        let related = &tail[..end];
        let styles = related
            .iter()
            .find(|v| v.kind == 4001)
            .map(|v| Runs::parse(v.data, s.encode_utf16().count()))
            .unwrap_or_default();
        let ranges = ranges(related, links, b)?;
        let paragraphs = paragraphs(
            &s,
            styles,
            master.get(&kind).map_or(&[], Vec::as_slice),
            &ranges,
        );
        result.push(Content { kind, paragraphs })
    }
    Ok(result)
}
pub(super) struct Context<'a> {
    pub external: &'a [Content],
    pub master: &'a Master,
    pub links: &'a Links,
}
impl Context<'_> {
    /// 本地文本优先，外部大纲兼容从零或从一编号的旧文件。
    pub fn shape(&self, record: Record<'_>, b: &mut Budget) -> Result<Option<Content>> {
        let Some(textbox) = children(record, b)?.into_iter().find(|v| v.kind == 0xf00d) else {
            return Ok(None);
        };
        let items = descendants(textbox, b)?;
        let local = contents(&items, self.master, self.links, b)?;
        let Some(mut content) = local.into_iter().next().or_else(|| {
            let index = items
                .iter()
                .find(|v| v.kind == 3998 && v.data.len() >= 4)?
                .data
                .le32(0)? as usize;
            self.external
                .get(index)
                .or_else(|| self.external.get(index.checked_sub(1)?))
                .cloned()
        }) else {
            return Ok(None);
        };
        let slots = styles::numbering(record, b)?;
        for p in &mut content.paragraphs {
            if let Some(&(Some(flag), start)) = slots.get(p.slot) {
                p.bullet = flag.then_some(Bullet {
                    level: p.depth,
                    ordered: true,
                    start,
                    explicit: false,
                })
            }
        }
        Ok(Some(content))
    }
}
impl Paragraph {
    /// 提取纯文字供备注和标题的判定使用。
    pub fn plain(&self) -> String {
        self.runs.iter().map(|v| v.text.as_str()).collect()
    }
    /// 保留段内链接和有可见样式的首尾空格。
    pub fn spans(&self) -> Vec<Value> {
        rich::spans(self.runs.clone(), true)
    }
}
impl Content {
    /// 表内多段文字以显式换行连接。
    pub fn html(&self) -> String {
        self.paragraphs
            .iter()
            .map(|p| rich::html(p.runs.clone(), true))
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join("<br/>")
    }
    /// 标题、嵌套列表和普通文字在同一个形状内依序输出。
    pub fn blocks(&self, heuristic: bool) -> Vec<Value> {
        let mut title = matches!(self.kind, 0 | 6)
            || heuristic
                && self
                    .paragraphs
                    .first()
                    .is_some_and(|p| p.bullet.is_none() && p.plain().trim().chars().count() <= 200);
        let mut blocks = vec![];
        let mut lists = Lists::default();
        for p in &self.paragraphs {
            let spans = p.spans();
            if spans.is_empty() {
                continue;
            }
            if let Some(bullet) = p.bullet {
                lists.push(&mut blocks, bullet, spans, true)
            } else {
                lists = Lists::default();
                if title {
                    blocks.push(json!({"type":"paragraph_title","level":2,"content":spans}));
                    title = false
                } else {
                    blocks.push(json!({"type":"text","content":spans}))
                }
            }
        }
        blocks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use docvortex_schema::InlineStyle;
    /// 超链接的结束索引跨过代理对和样式边界，段落内四个片段均可单独定位。
    #[test]
    fn link_across_styles() {
        let mut d = vec![6, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        d.extend([3, 0, 0, 0, 1, 0, 0, 0, 1, 0, 2, 0, 0, 0, 2, 0, 0, 0, 2, 0]);
        let result = paragraphs(
            "A😀BC",
            Runs::parse(&d, 5),
            &[],
            &[(1, 4, "https://example.org")],
        );
        let runs = &result[0].runs;
        assert_eq!(
            runs.iter()
                .map(|s| (s.text.as_str(), s.link.is_some()))
                .collect::<Vec<_>>(),
            vec![("A", false), ("😀", true), ("B", true), ("C", false)]
        );
        assert!(runs[1].styles.contains(&InlineStyle::Bold));
        assert!(runs[2].styles.contains(&InlineStyle::Italic));
    }
}
