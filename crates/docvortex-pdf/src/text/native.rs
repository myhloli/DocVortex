//! PDFium 原始字符到不可变文本快照。过滤、代理对恢复及叠字归并全程保留原始索引。
use super::*;
use docvortex_common::unicode::is_space;
use docvortex_core::{
    extraction,
    text_snapshot::{
        self as snap, Angle, Character, InputCharacter, Properties, SnapshotError, TextSnapshot,
    },
};
use std::{
    collections::{BTreeSet, HashMap},
    sync::LazyLock,
};
use unicode_normalization::UnicodeNormalization;

pub(crate) struct TextLayer {
    pub data: TextSnapshot,
    pub count: usize,
    pub unicode: BTreeSet<usize>,
}
/// 固定部首等价数据只用于一对多映射，不对正文全局替换。
static RADICALS: LazyLock<HashMap<char, char>> = LazyLock::new(|| {
    let mut pairs = HashMap::new();
    for line in include_str!("../../resources/EquivalentUnifiedIdeograph-17.0.0.txt").lines() {
        let Some((src, dst)) = line.split('#').next().unwrap().split_once(';') else {
            continue;
        };
        let hex = |s: &str| u32::from_str_radix(s.trim(), 16).expect("Unicode 部首表");
        let (lo, hi) = src.split_once("..").unwrap_or((src, src));
        for cp in hex(lo).max(0x2e80)..=hex(hi).min(0x2fdf) {
            pairs.insert(
                char::from_u32(cp).unwrap(),
                char::from_u32(hex(dst)).unwrap(),
            );
        }
    }
    pairs
});
/// 统一汉字的名称范围来自固定 UCD 16。排除部首、兼容表意文字和未赋值位置。
fn unified(c: char) -> bool {
    matches!(c as u32,0x3400..=0x4dbf|0x4e00..=0x9fff|0x20000..=0x2a6df|0x2a700..=0x2b739|0x2b740..=0x2b81d|0x2b820..=0x2cea1|0x2ceb0..=0x2ebe0|0x2ebf0..=0x2ee5d|0x30000..=0x3134a|0x31350..=0x323af)
}
/// 以单个字符串为单位缓存 Unicode 判断，空串不是空白。
fn register(props: &mut HashMap<String, Properties>, s: &str) {
    if !props.contains_key(s) {
        props.insert(
            s.into(),
            Properties {
                space: !s.is_empty() && s.chars().all(is_space),
                canonical: s.into(),
                han: s.chars().count() == 1 && s.chars().next().is_some_and(unified),
            },
        );
    }
}
/// 正负零属于同一个数值键。
pub(super) fn number(x: f64) -> u64 {
    if x == 0. { 0 } else { x.to_bits() }
}
/// 角度同时具有十进制保留三位与先乘千再取整两种键。
fn angle(x: f64) -> Angle {
    let v = if x.is_finite() { x } else { 0. };
    let rounded = format!("{v:.3}").parse().unwrap_or(0.);
    Angle {
        cos: v.cos(),
        sin: v.sin(),
        rounded: number(rounded),
        bucket: (v * 1000.).round_ties_even() as i64,
    }
}
/// 把快照内核的失败保留到原字符处理阶段。
fn failure(e: SnapshotError) -> DocumentError {
    match e {
        SnapshotError::MissingSource(i) => invalid(format!("missing character source index {i}")),
        SnapshotError::Invalid(msg) => invalid(msg),
    }
}
/// 将对象内首对有效原点投影到书写方向。没有相邻原点时保留 PDFium 的文本角。
fn writing_angles(chars: &mut [Character]) {
    let mut runs = snap::writing_runs(chars);
    let mut directions = HashMap::new();
    loop {
        let keys = snap::advance_writing_angles(chars, &mut runs, &directions);
        if keys.is_empty() {
            break;
        }
        for (dx, dy) in keys {
            let (x, y) = (f64::from_bits(dx), f64::from_bits(dy));
            let valid = x.hypot(y) > 0.001;
            directions.insert((dx, dy), (valid, if valid { y.atan2(x) } else { 0. }));
        }
    }
}
/// 只在内核提出的重叠候选内计算兼容等价关系。保留内容、屏蔽隐藏副本。
fn deduplicate(
    chars: Vec<Character>,
    mut props: HashMap<String, Properties>,
) -> Result<Vec<Character>> {
    for s in snap::mapping_metadata(&chars, &props) {
        let mut chars = s.chars();
        let value = match (chars.next(), chars.next()) {
            (Some(c @ '\u{2e80}'..='\u{2fdf}'), None) => {
                RADICALS.get(&c).copied().unwrap_or(c).to_string()
            }
            (Some(_), None) => s.nfkc().collect(),
            _ => s.clone(),
        };
        register(&mut props, &value);
        if let Some(prop) = props.get_mut(&s) {
            prop.canonical = value
        }
    }
    let glyphs = snap::mapping_groups(chars, &props);
    let mut angles = HashMap::new();
    for g in &glyphs {
        angles
            .entry(g.angle.to_bits())
            .or_insert_with(|| angle(g.angle));
    }
    let glyphs = snap::collapse_paints(glyphs, &angles, &props).map_err(failure)?;
    let pairs = snap::hidden_pairs(&glyphs, &angles, &props).map_err(failure)?;
    let mut normalized = HashMap::new();
    for (a, b) in &pairs {
        for ids in [a, b] {
            let text: String = ids.iter().map(|&i| glyphs[i].text.as_str()).collect();
            if let std::collections::hash_map::Entry::Vacant(slot) = normalized.entry(text) {
                let value: String = slot.key().nfkc().filter(|&c| !is_space(c)).collect();
                for c in value.chars() {
                    register(&mut props, &c.to_string())
                }
                slot.insert(value);
            }
        }
    }
    Ok(snap::suppress_hidden(glyphs, pairs, &normalized, &props)
        .into_iter()
        .flat_map(|g| g.chars)
        .collect())
}
/// 含多个来源的已合并字形不能再次触发同一映射错误。
fn retained(chars: &[Character], mut errors: HashMap<usize, u32>) -> BTreeSet<usize> {
    if errors.is_empty() {
        return BTreeSet::new();
    }
    for c in chars.iter().filter(|c| c.sources.len() > 1) {
        for id in &c.sources {
            errors.remove(id);
        }
    }
    chars
        .iter()
        .filter_map(|c| {
            let code = *errors.get(&c.index)?;
            (c.sources == [c.index] && code != 2 && c.text.chars().map(u32::from).eq([code]))
                .then_some(c.index)
        })
        .collect()
}
/// 页内字体按名称、标志、原始字号和字重去重。几何先转换到可见页框，再处理裁剪和重叠。
pub(crate) fn build(
    raw: raw::TextSnapshot,
    g: PageGeometry,
    extended: bool,
    visible_only: bool,
) -> Result<TextLayer> {
    let count = raw.records.len();
    let frame: Box4 = g.bbox.into();
    let mut rows = Vec::with_capacity(count);
    for r in &raw.records {
        let selected =
            if r.1 == 0. { r.2 } else { r.3 }.ok_or_else(|| invalid("Failed to get charbox."))?;
        rows.push((
            selected.into(),
            if extended { r.2.map(Into::into) } else { None },
            if extended { r.3.map(Into::into) } else { None },
            r.9.map(Into::into),
        ));
    }
    let geo = extraction::materialize(
        rows,
        frame,
        [
            (frame[2] - frame[0]).abs().ceil(),
            (frame[3] - frame[1]).abs().ceil(),
        ],
        g.rotation,
    );
    let face: Vec<_> = raw
        .fonts
        .iter()
        .map(|(bytes, flags)| (String::from_utf8_lossy(bytes).into_owned(), *flags))
        .collect();
    let mut props = HashMap::new();
    let mut fonts = vec![];
    let mut ids = HashMap::new();
    let mut input = Vec::with_capacity(count);
    for (index, (r, (bbox, loose, tight, origin))) in raw.records.iter().zip(geo).enumerate() {
        let (name, flags) = &face[r.4];
        let key = (name.as_str(), *flags, number(r.5), r.6);
        let font = *ids.entry(key).or_insert_with(|| {
            let i = fonts.len();
            fonts.push(snap::Font {
                name: name.clone(),
                name_id: r.4,
                flags: *flags,
                size: r.5,
                weight: r.6,
            });
            i
        });
        let (admitted, clip) = raw.visibility.get(&r.7).copied().unwrap_or((true, None));
        let text = char::from_u32(r.0)
            .unwrap_or(char::REPLACEMENT_CHARACTER)
            .to_string();
        register(&mut props, &text);
        input.push(InputCharacter {
            admitted,
            clip,
            character: Character {
                text,
                bbox,
                rotation: r.1,
                font,
                index,
                sources: vec![index],
                code: r.0,
                generated: r.10,
                object: r.7.checked_sub(1),
                mode: r.8,
                writing_angle: (g.rotation as f64).to_radians() - r.1,
                origin,
                loose,
                tight,
                visible: None,
            },
        });
    }
    let mut chars = snap::initialize(input, &props);
    writing_angles(&mut chars);
    if chars.iter().any(|c| c.mode == Some(3)) {
        for ch in &mut chars {
            ch.visible = Some(
                ch.object
                    .is_some_and(|n| raw.paint_visible.get(&(n + 1)) == Some(&true)),
            )
        }
    }
    let chars = snap::restore_surrogates(chars, count).map_err(failure)?;
    for ch in &chars {
        register(&mut props, &ch.text);
    }
    let chars = deduplicate(chars, props)?;
    let unicode = retained(&chars, raw.unicode_errors);
    Ok(TextLayer {
        data: TextSnapshot {
            chars,
            fonts,
            extended,
            visible_only,
        },
        count,
        unicode,
    })
}
impl TextLayer {
    /// 每次物化的字符都有独立的矩形和来源向量，只有不可变字体在调用内共享。
    pub fn chars(&self, extended: bool) -> Vec<Char> {
        let fonts: Vec<_> = self
            .data
            .fonts
            .iter()
            .map(|f| {
                Arc::new(Font {
                    name: f.name.clone(),
                    flags: f.flags,
                    size: f.size,
                    weight: f.weight,
                })
            })
            .collect();
        self.data
            .chars
            .iter()
            .map(|c| Char {
                bbox: c.bbox.into(),
                text: c.text.clone(),
                rotation: c.rotation,
                font: fonts[c.font].clone(),
                char_idx: c.index,
                source_indices: c.sources.clone(),
                raw_code: Some(c.code),
                text_object_id: c.object,
                text_render_mode: c.mode,
                writing_angle: c.writing_angle,
                origin: c.origin,
                is_generated: c.generated,
                loose_bbox: extended.then_some(c.loose),
                tight_bbox: extended.then_some(c.tight),
                text_is_visible: c.visible,
            })
            .collect()
    }
    /// 基于同一组坐标生成三份按索引访问的侧表。
    pub fn geometry(&self) -> PdfPageTextGeometry {
        PdfPageTextGeometry::from_chars(self.chars(true))
    }
}
