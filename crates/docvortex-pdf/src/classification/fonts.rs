//! 逐页检查字体资源，只有含缺失映射的 Identity CID 时才解析内容流统计实际使用量。
use super::*;
use crate::unicode::{entry, name};
use lopdf::{Dictionary, Document, Object, ObjectId, content::Content};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
#[derive(Default, Serialize, Debug)]
pub struct FontResources {
    pub triggered: bool,
    pub page_fonts: BTreeMap<usize, BTreeSet<String>>,
}
#[derive(Default, Serialize, Debug)]
pub struct FontUsage {
    pub font_names: BTreeSet<String>,
    pub cid_font_char_count: usize,
}
#[derive(Default, Serialize, Debug)]
pub struct FontSignals {
    pub cid_without_to_unicode: FontResources,
    pub cid_without_to_unicode_usage: BTreeMap<usize, FontUsage>,
    pub latin_charset_with_to_unicode: FontResources,
}
#[derive(Clone, Copy)]
struct Flags {
    cid: bool,
    latin: bool,
}
const STREAM_LIMIT: usize = 128 * 1024 * 1024;
/// 规范字形名称须恰好包含四到六位十六进制数字，且落入已知 CJK 窗口。
fn cjk_glyph(s: &str) -> bool {
    let Some(word) = s.strip_prefix("uni").or_else(|| s.strip_prefix('u')) else {
        return false;
    };
    (4..=6).contains(&word.len())
        && word.bytes().all(|b| b.is_ascii_hexdigit())
        && u32::from_str_radix(word, 16).is_ok_and(is_cjk)
}
/// 将字体声明去重，至少十个单拉丁字母且占半数以上，并排除明确的中文字符集。
fn latin_charset(doc: &Document, d: &Dictionary) -> Option<bool> {
    if name(doc, d, b"Subtype") != b"Type1" || entry(doc, d, b"ToUnicode").is_none() {
        return None;
    }
    let descriptor = entry(doc, d, b"FontDescriptor")?.as_dict().ok()?;
    let chars = lopdf::decode_text_string(entry(doc, descriptor, b"CharSet")?).ok()?;
    let glyphs: HashSet<_> = chars
        .split('/')
        .skip(1)
        .map(|s| s.split(char::is_whitespace).next().unwrap_or_default())
        .filter(|s| !s.is_empty())
        .collect();
    let latin = glyphs
        .iter()
        .filter(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_alphabetic())
        .count();
    Some(latin >= 10 && 2 * latin >= glyphs.len() && !glyphs.iter().any(|s| cjk_glyph(s)))
}
/// 资源别名不参与判断，单一字体的分析可以跨页重用。
fn flags(doc: &Document, d: &Dictionary) -> Flags {
    Flags {
        cid: name(doc, d, b"Subtype") == b"Type0"
            && matches!(name(doc, d, b"Encoding"), b"Identity-H" | b"Identity-V")
            && d.has(b"DescendantFonts")
            && !d.has(b"ToUnicode"),
        latin: latin_charset(doc, d).unwrap_or(false),
    }
}
/// 保留每个 Identity-H/V 原始双字节槽，避免转为 Unicode 后再计数。
fn cid_bytes(value: &Object) -> Option<usize> {
    let data = value.as_str().ok()?;
    data.len().is_multiple_of(2).then_some(data.len() / 2)
}
#[derive(Default)]
struct Analysis {
    fonts: HashMap<ObjectId, Flags>,
    active: HashSet<ObjectId>,
}
/// 获取当前资源词典下的子表，解析失败不执行部分内容。
fn dictionary<'a>(doc: &'a Document, d: &'a Dictionary, key: &[u8]) -> Option<&'a Dictionary> {
    entry(doc, d, key)?.as_dict().ok()
}
impl Analysis {
    /// 仅按间接引用缓存不可变字体属性，字体别名仍来自当前位置的资源键。
    fn font(&mut self, doc: &Document, key: &[u8], reference: &Object) -> Option<(String, Flags)> {
        let (id, obj) = doc.dereference(reference).ok()?;
        let d = obj.as_dict().ok()?;
        if d.is_empty() {
            return None;
        }
        let f = if let Some(id) = id {
            *self.fonts.entry(id).or_insert_with(|| flags(doc, d))
        } else {
            flags(doc, d)
        };
        let base = name(doc, d, b"BaseFont");
        let bytes = if base.is_empty() { key } else { base };
        Some((normalize(&String::from_utf8_lossy(bytes)).to_owned(), f))
    }
    /// 每页资源图按实际字典身份去重，处理共享资源、重复 Form 和环形资源关系。
    fn has_cid(&mut self, doc: &Document, resources: &Dictionary) -> Option<bool> {
        let mut queue = vec![resources];
        let mut seen = HashSet::new();
        while let Some(res) = queue.pop() {
            if !seen.insert(std::ptr::from_ref(res)) {
                continue;
            }
            if let Some(fonts) = dictionary(doc, res, b"Font") {
                for (key, value) in fonts.iter() {
                    if self.font(doc, key, value)?.1.cid {
                        return Some(true);
                    }
                }
            }
            if let Some(objects) = dictionary(doc, res, b"XObject") {
                for (_, v) in objects.iter() {
                    if let Ok((_, Object::Stream(s))) = doc.dereference(v)
                        && name(doc, &s.dict, b"Subtype") == b"Form"
                        && let Some(r) = dictionary(doc, &s.dict, b"Resources")
                    {
                        queue.push(r)
                    }
                }
            }
        }
        Some(false)
    }
    /// 只在内容流确实使用候选字体时累计；q/Q 保存和恢复字体，Form 继承当前图形状态后单独计数。
    fn usage(
        &mut self,
        doc: &Document,
        data: &[u8],
        res: &Dictionary,
        inherited: Option<(String, bool)>,
        out: &mut FontUsage,
    ) -> Option<()> {
        let fonts = dictionary(doc, res, b"Font");
        let objects = dictionary(doc, res, b"XObject");
        let mut current = inherited.clone();
        let mut stack = vec![];
        for op in Content::decode_strict(data).ok()?.operations {
            let args = &op.operands;
            match op.operator.as_str() {
                "q" => stack.push(current.clone()),
                "Q" => current = stack.pop().unwrap_or_else(|| inherited.clone()),
                "Tf" => {
                    let key = args.first()?.as_name().ok()?;
                    let (name, f) = self.font(doc, key, fonts?.get(key).ok()?)?;
                    current = Some((name, f.cid));
                }
                "Tj" | "'" | "\"" | "TJ" => {
                    let (name, cid) = current.as_ref()?;
                    if !cid {
                        continue;
                    }
                    let n = if op.operator == "TJ" {
                        let mut count = 0usize;
                        for v in args.first()?.as_array().ok()? {
                            if !matches!(v, Object::Integer(_) | Object::Real(_)) {
                                count = count.checked_add(cid_bytes(v)?)?
                            }
                        }
                        count
                    } else {
                        cid_bytes(args.last()?)?
                    };
                    if n != 0 {
                        out.font_names.insert(name.clone());
                        out.cid_font_char_count = out.cid_font_char_count.checked_add(n)?;
                    }
                }
                "Do" => {
                    let key = args.first()?.as_name().ok()?;
                    let (id, obj) = doc.dereference(objects?.get(key).ok()?).ok()?;
                    let stream = obj.as_stream().ok()?;
                    if name(doc, &stream.dict, b"Subtype") != b"Form" {
                        continue;
                    }
                    let id = id?;
                    if self.active.len() >= 128 || !self.active.insert(id) {
                        return None;
                    }
                    let r = dictionary(doc, &stream.dict, b"Resources").unwrap_or(res);
                    self.usage(
                        doc,
                        &stream.get_plain_content_with_limit(STREAM_LIMIT).ok()?,
                        r,
                        current.clone(),
                        out,
                    )?;
                    self.active.remove(&id);
                }
                _ => (),
            }
        }
        Some(())
    }
}
impl PdfDocument {
    /// 分类资源读取失败时交由上层采取保守分类，不把损坏字体误当作已通过验证。
    pub fn font_signals(&self, indices: &[usize]) -> Option<FontSignals> {
        let reader = self.reader()?;
        let doc = &reader.doc;
        let mut result = FontSignals::default();
        let mut state = Analysis::default();
        for &idx in indices {
            let page = reader.page_dictionary(idx)?;
            let Some(res) = dictionary(doc, &page, b"Resources") else {
                continue;
            };
            let mut aliases = HashMap::<String, HashMap<_, bool>>::new();
            if let Some(fonts) = dictionary(doc, res, b"Font") {
                for (key, v) in fonts.iter() {
                    let (name, f) = state.font(doc, key, v)?;
                    if name.is_empty() {
                        continue;
                    }
                    if f.cid {
                        result
                            .cid_without_to_unicode
                            .page_fonts
                            .entry(idx)
                            .or_default()
                            .insert(name.clone());
                    }
                    let ptr = std::ptr::from_ref(doc.dereference(v).ok()?.1);
                    aliases.entry(name).or_default().insert(ptr, f.latin);
                }
            }
            for (name, values) in aliases {
                if values.len() == 1 && values.values().all(|v| *v) {
                    result
                        .latin_charset_with_to_unicode
                        .page_fonts
                        .entry(idx)
                        .or_default()
                        .insert(name);
                }
            }
            if state.has_cid(doc, res)? {
                let data = doc
                    .get_page_content_with_limit(*reader.page_ids.get(idx)?, STREAM_LIMIT)
                    .ok()?;
                state.usage(
                    doc,
                    &data,
                    res,
                    None,
                    result.cid_without_to_unicode_usage.entry(idx).or_default(),
                )?
            }
        }
        result.cid_without_to_unicode.triggered =
            !result.cid_without_to_unicode.page_fonts.is_empty();
        result.latin_charset_with_to_unicode.triggered =
            !result.latin_charset_with_to_unicode.page_fonts.is_empty();
        Some(result)
    }
}
