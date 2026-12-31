//! PowerPoint 97–2003 的二进制读取，包含保存目录恢复、母版、形状、图表及演讲者备注。
use crate::{
    binary::{self, Bytes},
    officeart::{Budget, Record, Records, record_at},
    ole::{Ole, encrypted, malformed, over},
    slides, *,
};
use docvortex_schema::{BBox, ErrorKind};
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
mod assets;
mod persist;
mod shapes;
mod styles;
mod text;
use assets::Assets;
use persist::Persist;
use text::{Context, Links, Master};

/// 按 UTF-16LE 解码文本原子，忽略尾部终止符。
fn wide(bytes: &[u8]) -> String {
    binary::utf16le(bytes).trim_end_matches('\0').to_string()
}
/// 采集受当前文件预算约束的记录序列。
fn collect<'a>(mut items: Records<'a>, b: &mut Budget) -> Result<Vec<Record<'a>>> {
    let mut result = vec![];
    while let Some(v) = items.next(b)? {
        result.push(v)
    }
    Ok(result)
}
/// 只有容器的载荷才允许作为子记录序列。
fn children<'a>(record: Record<'a>, b: &mut Budget) -> Result<Vec<Record<'a>>> {
    if record.version != 15 {
        return Ok(vec![]);
    }
    collect(Records::new(record.data), b)
}
/// 按文档内顺序读取所有可见后代记录。
fn descendants<'a>(record: Record<'a>, b: &mut Budget) -> Result<Vec<Record<'a>>> {
    collect(Records::ppt(record), b)
}
/// 在后代中寻找首个指定记录，避免无谓展开剩余记录。
fn first<'a>(r: Record<'a>, kind: u16, b: &mut Budget) -> Result<Option<Record<'a>>> {
    let mut it = Records::ppt(r);
    while let Some(child) = it.next(b)? {
        if child.kind == kind {
            return Ok(Some(child));
        }
    }
    Ok(None)
}
struct Presentation<'a> {
    layout: Persist<'a>,
    masters: IndexMap<u32, Master>,
    fallback: Master,
    links: Links,
    assets: Assets,
}
impl Presentation<'_> {
    /// 母版与外部大纲按当前页单独解析，隐藏页与原模型一样保留。
    fn slide(&self, r: Record<'_>, id: Option<u32>, b: &mut Budget) -> Result<Vec<Value>> {
        let master = first(r, 1007, b)?
            .and_then(|r| r.data.le32(12))
            .filter(|v| *v != 0)
            .and_then(|n| self.masters.get(&n))
            .unwrap_or(&self.fallback);
        let items = id
            .and_then(|i| self.layout.external.get(&i))
            .map_or(&[][..], Vec::as_slice);
        let external = text::contents(items, master, &self.links, b)?;
        let ctx = Context {
            external: &external,
            master,
            links: &self.links,
        };
        shapes::page(r, &ctx, &self.assets, self.layout.size, b)
    }
    /// 将带编号的备注直接绑定到幻灯片，未绑定的备注按出现顺序分配。
    fn pages(&self, b: &mut Budget) -> Result<RawPages> {
        let layout = &self.layout;
        let ctx = Context {
            external: &[],
            master: &self.fallback,
            links: &self.links,
        };
        let mut bound = HashMap::new();
        let mut unbound = vec![];
        for &(reference, _) in &layout.entries[2] {
            let Some(note) = layout.get(reference, b)?.filter(|n| n.kind == 1008) else {
                continue;
            };
            let id = first(note, 1009, b)?
                .and_then(|v| v.data.le32(0))
                .filter(|v| *v != 0);
            let paragraphs = shapes::notes(note, &ctx, b)?;
            if !paragraphs.is_empty() {
                if let Some(id) = id {
                    bound.insert(id, paragraphs);
                } else {
                    unbound.push(paragraphs)
                }
            }
        }
        let mut floating = unbound.iter();
        let mut pages = vec![];
        let mut used = HashSet::new();
        for &(reference, id) in &layout.entries[0] {
            let mut page = vec![];
            if let Some(r) = layout.get(reference, b)?.filter(|v| v.kind == 1006)
                && used.insert(r.offset)
            {
                page = self.slide(r, Some(reference), b)?;
            }
            if let Some(values) = bound.get(&id).or_else(|| floating.next()) {
                page.extend(values.iter().cloned())
            }
            pages.push(page)
        }
        if used.is_empty() {
            pages.clear();
            let mut roots = Records::new(layout.data);
            while let Some(r) = roots.next(b)? {
                if r.kind == 1006 && r.version == 15 {
                    pages.push(self.slide(r, None, b)?)
                }
            }
        }
        if pages.is_empty() {
            let items = collect(Records::new(layout.data), b)?;
            let elements = shapes::plain(
                text::contents(&items, &self.fallback, &self.links, b)?,
                5760.,
            );
            if !elements.is_empty() {
                pages.push(slides::arrange(elements))
            }
        }
        if pages.is_empty()
            && !layout.recovered
            && !self.masters.is_empty()
            && !children(layout.document, b)?
                .iter()
                .any(|v| v.kind == 4080 && v.instance == 0)
        {
            pages.push(vec![])
        }
        if pages.is_empty() {
            return Err(malformed("PPT contains no recoverable slides or text"));
        }
        if let Some(v) = pages
            .iter_mut()
            .flatten()
            .find(|v| v["type"] == "paragraph_title")
        {
            v["type"] = json!("doc_title");
            v["level"] = json!(1)
        }
        raw_pages(pages)
    }
}
pub struct PptModel;
impl PptModel {
    /// 从用户编辑链和持久化目录恢复当前幻灯片版本，保留原始页序。
    pub fn predict(&self, data: &[u8]) -> Result<RawPages> {
        let mut ole = Ole::open(data)?;
        let source = ole.read("PowerPoint Document")?;
        let user = ole.optional("Current User")?;
        let pictures = ole.optional("Pictures")?;
        let mut b = Budget {
            count: 0,
            source: "ppt",
        };
        let layout = Persist::load(&source, &user, &mut b)?;
        let links = text::links(layout.document, &mut b)?;
        let assets = Assets::load(&layout, &pictures, &mut b)?;
        let masters = text::masters(&layout, &mut b)?;
        let fallback = masters.first().map(|(_, m)| m).cloned().unwrap_or_default();
        Presentation {
            layout,
            links,
            assets,
            masters,
            fallback,
        }
        .pages(&mut b)
    }
}

/// 将受控的 PPT 文档记录直接送入原图片收集入口，仅用于原测试的 BSE 编号及预算回放。
#[cfg(all(test, feature = "validation"))]
pub(crate) fn contract_images(data: &[u8]) -> Result<HashMap<u32, crate::officeart::Picture>> {
    let layout = Persist {
        document: Record {
            version: 15,
            kind: 1000,
            data,
            ..Default::default()
        },
        data,
        recovered: false,
        offsets: Default::default(),
        entries: Default::default(),
        external: Default::default(),
        size: [0.; 2],
    };
    Ok(Assets::load(&layout, &[], &mut Budget::default())?.pictures)
}
