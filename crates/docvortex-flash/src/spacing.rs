//! 词界与连字间隙。显式几何侧表优先于字形自身的可选原点、墨迹框。
use super::*;
use docvortex_core::{
    text_snapshot::{Character, Font, TextSnapshot},
    text_spacing as kernel,
};

/// 将借用字符转换成统一内核记录，字号参与去重和连字字体等价判断。
pub(crate) fn snapshot<'a>(
    chars: impl IntoIterator<Item = &'a Char>,
    g: Option<&PdfPageTextGeometry>,
    dedup: bool,
) -> TextSnapshot {
    let mut fonts = vec![];
    let mut keys = HashMap::new();
    let chars = chars
        .into_iter()
        .map(|c| {
            let f = &c.font;
            let font = *keys
                .entry((&f.name, f.flags, f.size.to_bits(), f.weight))
                .or_insert_with(|| {
                    let id = fonts.len();
                    fonts.push(Font {
                        name: f.name.clone(),
                        name_id: id,
                        flags: f.flags,
                        size: f.size,
                        weight: f.weight,
                    });
                    id
                });
            let index = c.char_idx;
            let origin = g.and_then(|v| v.origins.get(&index)).copied().or(c.origin);
            let tight = g
                .and_then(|v| v.tight_bboxes.get(&index))
                .copied()
                .or(c.tight_bbox.flatten());
            Character {
                text: c.text.clone(),
                index,
                font,
                tight,
                origin,
                generated: c.is_generated,
                object: c.text_object_id,
                writing_angle: c.writing_angle,
                bbox: if dedup {
                    c.bbox.0
                } else {
                    tight.unwrap_or(c.bbox.0)
                },
                sources: if dedup {
                    if c.source_indices.is_empty() {
                        vec![index]
                    } else {
                        c.source_indices.clone()
                    }
                } else {
                    vec![]
                },
                rotation: if dedup { c.rotation } else { 0. },
                visible: if dedup { c.text_is_visible } else { None },
                mode: if dedup { c.text_render_mode } else { None },
                code: 0,
                loose: None,
            }
        })
        .collect();
    TextSnapshot {
        chars,
        fonts,
        extended: true,
        visible_only: false,
    }
}
/// 与快照路径一致，仅为内核未直接分类的非 ASCII 字母和数字准备 Unicode 属性。
pub(crate) fn categories(data: &TextSnapshot) -> (HashSet<char>, HashSet<char>) {
    let mut letters = HashSet::new();
    let mut digits = HashSet::new();
    for c in data
        .chars
        .iter()
        .flat_map(|v| v.text.chars())
        .filter(|v| !v.is_ascii() && !kernel::is_cjk(*v))
    {
        if ucd::is_decimal(c) {
            digits.insert(c);
            letters.insert(c);
        } else if ucd::is_alpha(c) {
            letters.insert(c);
        }
    }
    (letters, digits)
}
/// 一次完成整行词界、中文生成空格和连字展开间隙判定，所有位置相对输入行。
pub(crate) fn boundaries(
    chars: &[Char],
    g: Option<&PdfPageTextGeometry>,
) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
    let data = snapshot(chars, g, false);
    let (letters, digits) = categories(&data);
    kernel::boundaries(&data, &letters, &digits)
}
/// 只移除同向、同基线并经 PDFium 确认生成的中文间隙。
pub fn is_generated_cjk_space(
    left: &Char,
    space: &Char,
    right: &Char,
    g: Option<&PdfPageTextGeometry>,
) -> bool {
    if space.text != " " {
        return false;
    }
    let s = snapshot([left, space, right], g, false);
    kernel::generated_cjk_space(&s.chars[0], &s.chars[1], &s.chars[2])
}
/// 只考察可能参与同一个连字的三个前置字符和后方首字符。
pub fn is_ligature_expansion_space(
    chars: &[Char],
    index: usize,
    g: Option<&PdfPageTextGeometry>,
) -> bool {
    if index == 0 || index >= chars.len().saturating_sub(1) || chars[index].text != " " {
        return false;
    }
    let a = index.saturating_sub(3);
    let s = snapshot(&chars[a..index + 2], g, false);
    kernel::ligature_expansion_space(&s.chars.iter().collect::<Vec<_>>(), index - a)
}
/// 判断相邻字形之间是否需要还原一个真实词界。
pub fn needs_tight_space(left: &Char, right: &Char, g: Option<&PdfPageTextGeometry>) -> bool {
    let s = snapshot([left, right], g, false);
    let (letters, digits) = categories(&s);
    kernel::needs_space(&s, 0, 1, &letters, &digits)
}
/// 在不改变原始记录的前提下还原行文本，连续 PDF 空白不做全局折叠。
pub fn join_tight_text(chars: &[Char], g: Option<&PdfPageTextGeometry>) -> String {
    let (inserted, cjk, lig) = boundaries(chars, g);
    let mut out = String::new();
    for (i, c) in chars.iter().enumerate() {
        if cjk.binary_search(&i).is_ok() || lig.binary_search(&i).is_ok() {
            continue;
        }
        if inserted.binary_search(&i).is_ok() {
            out.push(' ')
        }
        out.push_str(&c.text);
    }
    out
}
