//! 仅对待判定的字符检查字体。副本中插入独占的私用区标记，再由同一 PDFium 实测位置、角度和生成状态。
mod cmap;
mod fonts;
use super::*;
use docvortex_common::symbols::{canonical_symbol, symbol_font_info};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream, dictionary};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
};

pub(super) type Replacements = HashMap<usize, u32>;
pub(crate) struct ObjectReader {
    pub doc: Document,
    pub page_ids: Vec<ObjectId>,
    fonts: RefCell<HashMap<ObjectId, fonts::Evidence>>,
}
/// 字典直接值和间接引用使用相同的读取约定。
pub(crate) fn entry<'a>(doc: &'a Document, d: &'a Dictionary, key: &[u8]) -> Option<&'a Object> {
    d.get_deref(key, doc).ok()
}
/// 只识别 Name 类型的字面值。
pub(crate) fn name<'a>(doc: &'a Document, d: &'a Dictionary, key: &[u8]) -> &'a [u8] {
    entry(doc, d, key)
        .and_then(|v| v.as_name().ok())
        .unwrap_or_default()
}
impl ObjectReader {
    /// 首次需要访问资源树时才解析原件，失败不影响 PDFium 的主读取流程。
    pub fn new(bytes: &[u8]) -> Option<Self> {
        let doc = Document::load_mem(bytes).ok()?;
        let page_ids = doc.page_iter().collect();
        Some(Self {
            doc,
            page_ids,
            fonts: RefCell::default(),
        })
    }
    /// 在单页副本中补全可继承的四项资源，避免祖先环路和无关页面进入校验。
    pub fn page_dictionary(&self, index: usize) -> Option<Dictionary> {
        let mut src = self.doc.get_dictionary(*self.page_ids.get(index)?).ok()?;
        let mut page = src.clone();
        for _ in 0..128 {
            let Some(parent) = entry(&self.doc, src, b"Parent").and_then(|x| x.as_dict().ok())
            else {
                break;
            };
            for k in [&b"MediaBox"[..], b"CropBox", b"Rotate", b"Resources"] {
                if !page.has(k)
                    && let Ok(v) = parent.get(k)
                {
                    page.set(k, v.clone())
                }
            }
            src = parent;
        }
        page.remove(b"Parent");
        Some(page)
    }
    /// 跨页缓存同一间接字体的字形证据。直接字典没有跨页身份。
    fn inspect(&self, id: Option<ObjectId>, font: &Dictionary) -> fonts::Evidence {
        if let Some(id) = id {
            return self
                .fonts
                .borrow_mut()
                .entry(id)
                .or_insert_with(|| fonts::inspect(&self.doc, font))
                .clone();
        }
        fonts::inspect(&self.doc, font)
    }
}

struct Probe<'a> {
    source: &'a ObjectReader,
    dst: Document,
    seen: HashSet<ObjectId>,
    fonts: HashMap<ObjectId, ObjectId>,
    deny_direct: bool,
    available: std::vec::IntoIter<u16>,
    markers: HashMap<u32, (u32, u32)>,
}
impl Probe<'_> {
    /// 同一间接字体只分配一次标记，直接字体则在当前资源字典中替换。
    fn font(&mut self, font: &Object) -> Option<ObjectId> {
        let (id, font) = self.source.doc.dereference(font).ok()?;
        if let Some(prev) = id.and_then(|k| self.fonts.get(&k)) {
            return Some(*prev);
        }
        let dict = font.as_dict().ok()?;
        let evidence = self.source.inspect(id, dict);
        self.deny_direct |= evidence.deny_direct;
        let repair = evidence.repair?;
        let mut map = repair.map;
        for (k, slot) in repair.slots {
            let marker = self.available.next()?;
            self.markers.insert(marker as u32, slot);
            map.mapping.insert(k, marker.to_be_bytes().to_vec());
        }
        let mut updated = dict.clone();
        updated.set(
            "ToUnicode",
            self.dst
                .add_object(Stream::new(dictionary! {}, map.probe())),
        );
        let new_id = self.dst.add_object(updated);
        if let Some(id) = id {
            self.fonts.insert(id, new_id);
        }
        Some(new_id)
    }
    /// 逐层访问 Form，保留共享 XObject 的原编号，不解析或重新解释内容指令。
    fn resources(&mut self, res: &Object, depth: usize) -> Option<Dictionary> {
        if depth >= 32 {
            return None;
        }
        let doc = &self.source.doc;
        let mut resources = doc.dereference(res).ok()?.1.as_dict().ok()?.clone();
        if let Some(dict) = entry(doc, &resources, b"Font").and_then(|v| v.as_dict().ok()) {
            let mut fonts = dict.clone();
            for (_, value) in fonts.iter_mut() {
                if let Some(id) = self.font(value) {
                    *value = Object::Reference(id)
                }
            }
            resources.set("Font", fonts);
        }
        if let Some(dict) = entry(doc, &resources, b"XObject").and_then(|v| v.as_dict().ok()) {
            for (_, reference) in dict.iter() {
                let Ok((Some(id), Object::Stream(form))) = doc.dereference(reference) else {
                    continue;
                };
                if name(doc, &form.dict, b"Subtype") != b"Form" || !self.seen.insert(id) {
                    continue;
                }
                let before = self.markers.len();
                if let Ok(nested) = form.dict.get(b"Resources")
                    && let Some(updated) = self.resources(nested, depth + 1)
                    && (before != self.markers.len() || !self.fonts.is_empty())
                {
                    let mut copy = form.clone();
                    copy.dict.set("Resources", updated);
                    self.dst.set_object(id, copy);
                }
            }
        }
        Some(resources)
    }
    /// 仅复制本页可达的对象，保留字体文件和流的原始压缩数据。
    fn render(&mut self, mut page: Dictionary) -> Option<raw::TextSnapshot> {
        let out = &mut self.dst;
        page.remove(b"Annots");
        page.remove(b"B");
        let parent = out.new_object_id();
        page.set("Parent", parent);
        let id = out.add_object(page);
        out.set_object(
            parent,
            dictionary! {"Type"=>"Pages","Kids"=>vec![id.into()],"Count"=>1},
        );
        let root = out.add_object(dictionary! {"Type"=>"Catalog","Pages"=>parent});
        out.trailer.set("Root", root);
        for _ in 0..128 {
            let mut changed = false;
            for id in out.traverse_objects(|_| {}) {
                if let std::collections::btree_map::Entry::Vacant(slot) = out.objects.entry(id)
                    && let Some(value) = self.source.doc.objects.get(&id)
                {
                    slot.insert(value.clone());
                    changed = true;
                }
            }
            if !changed {
                let mut bytes = Vec::new();
                out.save_to(&mut bytes).ok()?;
                let doc = raw::PdfDocument::open(bytes).ok()?;
                return doc.page(0).ok()?.text_snapshot().ok();
            }
        }
        None
    }
}
/// 对有证据的文字做一次全页对照；出现任何无法解释的新增变化时整批放弃探测结果。
fn verify(
    page: &PdfPage<'_>,
    snap: &raw::TextSnapshot,
    extended: bool,
    indices: Vec<usize>,
    direct: &mut Replacements,
) -> Option<()> {
    let reader = page.doc.reader()?;
    let mut source = reader.page_dictionary(page.index)?;
    let occupied: HashSet<_> = snap.records.iter().map(|x| x.0).collect();
    let free = (0xe000..0xf900)
        .filter(|i| !occupied.contains(i))
        .map(|n| n as u16)
        .collect::<Vec<_>>();
    let mut probe = Probe {
        source: reader,
        dst: Document::with_version(reader.doc.version.clone()),
        seen: HashSet::new(),
        fonts: HashMap::new(),
        deny_direct: false,
        available: free.into_iter(),
        markers: HashMap::new(),
    };
    if reader.doc.max_id > u32::MAX - 65536 {
        return None;
    }
    probe.dst.max_id = reader.doc.max_id;
    let res = probe.resources(source.get(b"Resources").ok()?, 0)?;
    if probe.deny_direct {
        direct.clear()
    }
    if probe.markers.is_empty() || probe.available.len() == 0 {
        return None;
    }
    source.set("Resources", res);
    let full;
    let original = if extended {
        snap
    } else {
        full = page.inner.text_snapshot().ok()?;
        &full
    };
    let other = probe.render(source)?;
    if original.records.len() != snap.records.len()
        || other.records.len() != snap.records.len()
        || original
            .records
            .iter()
            .zip(&other.records)
            .any(|(a, b)| a.0 != b.0 && !probe.markers.contains_key(&b.0))
    {
        return None;
    }
    for i in indices {
        let (a, b) = (&original.records[i], &other.records[i]);
        if let Some(&(old, new)) = probe.markers.get(&b.0)
            && a.0 != b.0
            && (a.0 == 0 || a.0 == old)
            && a.0 != new
            && a.1 == b.1
            && a.2 == b.2
            && a.3 == b.3
            && a.10 == Some(false)
            && b.10 == Some(false)
        {
            direct.insert(i, new);
        }
    }
    Some(())
}
/// 普通文本不加载额外的 PDF 解析器；符号字体可以在无资源树时直接恢复规范私用区。
pub(super) fn recover(
    page: &PdfPage<'_>,
    snap: &raw::TextSnapshot,
    extended: bool,
) -> Replacements {
    let fonts: Vec<_> = snap
        .fonts
        .iter()
        .map(|(bytes, flags)| {
            let name = std::str::from_utf8(bytes).unwrap_or_default();
            let canonical = symbol_font_info(name).1;
            (name, canonical, flags & 4 != 0 || canonical)
        })
        .collect();
    let mut direct = Replacements::new();
    let mut indices = Vec::new();
    for (i, r) in snap.records.iter().enumerate() {
        if r.7 == 0 || r.10 != Some(false) {
            continue;
        }
        let (font, canonical, symbolic) = fonts.get(r.4).copied().unwrap_or_default();
        if r.0 == 0 || (canonical && (0xf020..=0xf0ff).contains(&r.0)) || (symbolic && r.0 <= 255) {
            indices.push(i);
            if let Some(ch) = canonical_symbol(font, r.0) {
                direct.insert(i, ch as u32);
            }
        }
    }
    if !indices.is_empty() {
        verify(page, snap, extended, indices, &mut direct);
    }
    direct.retain(|_, v| {
        char::from_u32(*v).is_some_and(|c| !c.is_control() && c != char::REPLACEMENT_CHARACTER)
    });
    direct
}
