//! 按实际字体资源而非 BaseFont 名称判定字符映射。优先检查 Differences，符号字体还须交叉验证各 cmap 子表。
use super::{
    cmap::{MAX_BYTES, Map},
    entry, name,
};
use docvortex_common::{symbols::symbol_font_info, unicode::category};
use lopdf::{Dictionary, Document, Object};
use read_fonts::ps::{agl, type1::Type1Font};
use std::collections::{BTreeMap, HashSet};
use ttf_parser::{Face, PlatformId, Tag, cff};
use unicode_normalization::UnicodeNormalization;

const FONT_LIMIT: usize = 2 * 1024 * 1024;
type Slots = BTreeMap<u8, (u32, u32)>;
#[derive(Clone)]
pub(super) struct Repair {
    pub map: Map,
    pub slots: Slots,
}
#[derive(Clone, Default)]
pub(super) struct Evidence {
    pub repair: Option<Repair>,
    pub deny_direct: bool,
}
/// 编码表内的序号按实际字节递增，重复、越界或非名称值均终止修复。
fn differences<'a>(doc: &'a Document, font: &'a Dictionary) -> Option<BTreeMap<u8, &'a str>> {
    let mut names = BTreeMap::new();
    let Some(d) = entry(doc, font, b"Encoding").and_then(|x| x.as_dict().ok()) else {
        return Some(names);
    };
    let Some(a) = entry(doc, d, b"Differences") else {
        return Some(names);
    };
    let mut index = -1;
    for item in a.as_array().ok()? {
        if let Object::Integer(n) = item {
            index = *n;
            continue;
        }
        let label = std::str::from_utf8(item.as_name().ok()?).ok()?;
        if names.insert(u8::try_from(index).ok()?, label).is_some() {
            return None;
        }
        index += 1;
    }
    Some(names)
}
/// 拒绝复合字形、控制码、替换字符及模棱两可的兼容分解。
fn glyph(s: &str, aliases: bool) -> Option<char> {
    let base = s.split('.').next()?;
    if base.contains('_') || base.is_empty() {
        return None;
    }
    let ch = match s {
        "prime" if aliases => '′',
        "parenleftbig" if aliases => '(',
        "parenrightbig" if aliases => ')',
        _ => agl::name_to_char(s)?,
    };
    if ch == char::REPLACEMENT_CHARACTER
        || category(ch).starts_with('C')
        || (aliases && std::iter::once(ch).nfkc().count() != 1)
    {
        return None;
    }
    Some(ch)
}
/// 只使用真实内嵌的字形目录，Type 1 交给 Fontations，CFF 交给 ttf-parser。
fn available(doc: &Document, descriptor: &Dictionary) -> Option<HashSet<String>> {
    if let Some(obj) = entry(doc, descriptor, b"FontFile") {
        let stream = obj.as_stream().ok()?;
        let len = |k: &[u8]| entry(doc, &stream.dict, k).map_or(0, |v| v.as_i64().unwrap_or(-1));
        let (a, b, c) = (len(b"Length1"), len(b"Length2"), len(b"Length3"));
        if a <= 0 || b <= 0 || c < 0 || a.checked_add(b)?.checked_add(c)? > FONT_LIMIT as i64 {
            return None;
        }
        let data = stream.get_plain_content_with_limit(FONT_LIMIT).ok()?;
        let font = Type1Font::new(&data).ok()?;
        return Some(font.glyph_names().map(|(_, s)| s.to_owned()).collect());
    }
    let stream = entry(doc, descriptor, b"FontFile3")?.as_stream().ok()?;
    if name(doc, &stream.dict, b"Subtype") != b"Type1C" {
        return None;
    }
    let data = stream.get_plain_content_with_limit(FONT_LIMIT).ok()?;
    let table = cff::Table::parse(&data)?;
    Some(
        (0..table.number_of_glyphs())
            .filter_map(|id| table.glyph_name(ttf_parser::GlyphId(id)).map(str::to_owned))
            .collect(),
    )
}
/// 映射为 NUL 的字节需有字形名，缺少整个 ToUnicode 时更要求嵌入的符号字模证明。
fn repair_differences(
    doc: &Document,
    font: &Dictionary,
    names: BTreeMap<u8, &str>,
    map: Option<Map>,
) -> Option<Repair> {
    if names.is_empty() {
        return None;
    }
    let mut slots = Slots::new();
    let map = if font.has(b"ToUnicode") {
        let map = map?;
        for (k, id) in names {
            if map.mapping.get(&k).is_some_and(|v| v == &[0u8, 0])
                && let Some(ch) = glyph(id, false)
            {
                slots.insert(k, (0, ch as u32));
            }
        }
        map
    } else {
        if name(doc, font, b"Subtype") != b"Type1" {
            return None;
        }
        let descriptor = entry(doc, font, b"FontDescriptor")?.as_dict().ok()?;
        if entry(doc, descriptor, b"Flags")?.as_i64().ok()? & 4 == 0 {
            return None;
        }
        let proposed: Vec<_> = names
            .into_iter()
            .filter_map(|(k, id)| {
                let ch = glyph(id, true)? as u32;
                (ch != k as u32).then_some((k, id, ch))
            })
            .collect();
        if proposed.is_empty() {
            return None;
        }
        let keys = available(doc, descriptor)?;
        for (k, id, ch) in proposed {
            if keys.contains(id) {
                slots.insert(k, (k as u32, ch));
            }
        }
        Map {
            ranges: vec![[0, 255]],
            ..Default::default()
        }
    };
    (!slots.is_empty()).then_some(Repair { map, slots })
}
/// 规范 Symbol 的三个历史字符用希腊字母码位，其他名称必须能唯一确定单个字符。
fn symbol_glyph(s: &str) -> Option<char> {
    if s == ".notdef" || s.starts_with("glyph") {
        return None;
    }
    Some(match glyph(s, true)? {
        'Ω' => 'Ω',
        '∆' => 'Δ',
        'µ' => 'μ',
        c => c,
    })
}
/// Windows 符号码、Unicode 子表和旧 Mac Roman 子表必须一致；冲突时页面禁止推测私用码。
fn truetype(doc: &Document, font: &Dictionary, map: &Map) -> Option<(Slots, bool)> {
    let ds = entry(doc, font, b"FontDescriptor")?.as_dict().ok()?;
    let s = entry(doc, ds, b"FontFile2")?.as_stream().ok()?;
    if entry(doc, &s.dict, b"Length1").is_some_and(|x| x.as_i64().unwrap_or(0) > FONT_LIMIT as i64)
    {
        return None;
    }
    let bytes = s.get_plain_content_with_limit(FONT_LIMIT).ok()?;
    let face = Face::parse(&bytes, 0).ok()?;
    if !face
        .raw_face()
        .table(Tag::from_bytes(b"post"))?
        .starts_with(&[0, 2, 0, 0])
    {
        return None;
    }
    let cmap = face.tables().cmap?;
    let mut slots = Slots::new();
    let mut conflict = false;
    for (&code, dst) in &map.mapping {
        let mut names = HashSet::new();
        for t in cmap.subtables {
            let count = if t.platform_id == PlatformId::Macintosh && t.encoding_id == 0 {
                1
            } else if t.is_unicode() || t.platform_id == PlatformId::Windows && t.encoding_id == 0 {
                2
            } else {
                continue;
            };
            for slot in [code as u32, 0xf000 | code as u32].into_iter().take(count) {
                if let Some(id) = t.glyph_index(slot)
                    && let Some(label) = face.glyph_name(id)
                {
                    names.insert(label);
                }
            }
        }
        let mut targets = names.iter().map(|s| symbol_glyph(s));
        if let Some(Some(ch)) = targets.next()
            && targets.all(|c| c == Some(ch))
        {
            if dst.len() == 2 {
                let before = u16::from_be_bytes([dst[0], dst[1]]) as u32;
                if before != ch as u32 && (before <= 255 || (0xf020..=0xf0ff).contains(&before)) {
                    slots.insert(code, (before, ch as u32));
                }
            }
        } else if names.len() > 1 {
            conflict = true
        }
    }
    Some((slots, conflict))
}
/// 一次提取某个字体允许的原始码、目标值以及是否准许直接私用码恢复。
pub(super) fn inspect(doc: &Document, font: &Dictionary) -> Evidence {
    let kind = name(doc, font, b"Subtype");
    if !matches!(kind, b"Type1" | b"TrueType") {
        return Evidence::default();
    }
    let symbol = symbol_font_info(&String::from_utf8_lossy(name(doc, font, b"BaseFont"))).1;
    let encoded = font.has(b"Encoding");
    let mut result = Evidence {
        deny_direct: symbol && encoded,
        ..Default::default()
    };
    let Some(names) = differences(doc, font) else {
        return result;
    };
    let canonical = kind == b"TrueType" && symbol && !encoded && font.has(b"ToUnicode");
    if names.is_empty() && !canonical {
        return result;
    }
    let map = entry(doc, font, b"ToUnicode")
        .and_then(|s| s.as_stream().ok())
        .and_then(|s| s.get_plain_content_with_limit(MAX_BYTES).ok())
        .and_then(|data| Map::read(&data));
    if !names.is_empty() {
        result.repair = repair_differences(doc, font, names, map.clone());
    }
    if canonical && result.repair.is_none() {
        if let Some(map) = map {
            if let Some((slots, conflict)) = truetype(doc, font, &map) {
                result.deny_direct = conflict;
                if !slots.is_empty() {
                    result.repair = Some(Repair { map, slots });
                }
            }
        } else {
            result.deny_direct = true
        }
    }
    result
}
