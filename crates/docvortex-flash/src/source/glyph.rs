//! 字体描述符缺失字重时，以同页常用字体的字母墨迹为对照，只有候选充分才栅格化。
use super::*;
use docvortex_core::{pixels, rule_graphics};
use indexmap::IndexSet;
type Font<'a> = (&'a str, i32, i32);
type Mask = (Vec<u8>, f64);
/// 去除 PDF 子集前缀，将标记为未知的字重统一归零。
fn font(c: &Char) -> Font<'_> {
    let f = &c.font;
    let n = &f.name;
    let b = n.as_bytes();
    (
        if b.get(6) == Some(&b'+') && b[..6].iter().all(u8::is_ascii_uppercase) {
            &n[7..]
        } else {
            n.as_str()
        },
        f.flags,
        f.weight.max(0),
    )
}
/// 同一字体只统计直立、尚未声明粗体的 ASCII 字母。
fn samples<'a>(
    lines: &'a [Item],
    g: &PdfPageTextGeometry,
) -> (IndexSet<Font<'a>>, Vec<rule_graphics::GlyphSamples>) {
    let mut keys = IndexSet::new();
    let mut samples = vec![];
    let mut excluded = HashSet::new();
    for c in lines.iter().filter(|l| l.angle == 0).flat_map(|l| &l.chars) {
        let [letter @ (b'a'..=b'z' | b'A'..=b'Z')] = c.text.as_bytes() else {
            continue;
        };
        let key = font(c);
        if key.1 & 64 != 0 || excluded.contains(&key) {
            continue;
        }
        if !keys.contains(&key) && inline::detection::bold(c) {
            excluded.insert(key);
            continue;
        }
        let (id, _) = keys.insert_full(key);
        if let Some(b) = geo::normalize(
            g.tight_bboxes
                .get(&c.char_idx)
                .copied()
                .or(c.tight_bbox.flatten()),
            true,
        ) {
            samples.push((id, *letter, b))
        }
    }
    (
        keys,
        rule_graphics::glyph_font_groups(samples)
            .into_iter()
            .filter(|(_, n, v)| *n >= 20 && v.len() >= 8)
            .collect(),
    )
}
/// 返回二值墨迹的投票数。
fn count(bits: &[u8]) -> u32 {
    bits.iter().map(|v| v.count_ones()).sum()
}
/// 逐字母取墨迹面积的上中位样本，保持等面积时的首次采集顺序。
fn masks(
    page: &docvortex_pdf::PdfPageImage,
    groups: &[&rule_graphics::GlyphSamples],
) -> Result<HashMap<(usize, u8), Mask>> {
    let mut ids = vec![];
    let mut bounds = vec![];
    for (id, _, letters) in groups.iter().copied() {
        for (letter, boxes) in letters {
            for &b in boxes {
                let q: [i64; 4] = std::array::from_fn(|i| {
                    let x = b[i] * page.scale;
                    if i < 2 {
                        x.floor() as i64
                    } else {
                        x.ceil() as i64
                    }
                });
                if q.iter().any(|v| v.unsigned_abs() > 1_000_000_000) || q[0] > q[2] || q[1] > q[3]
                {
                    return Err(invalid("glyph coordinates exceed native bitmap bounds"));
                }
                ids.push((*id, letter.as_bytes()[0]));
                bounds.push(q);
            }
        }
    }
    let g = &page.image;
    let gray = g
        .pixels()
        .as_chunks::<3>()
        .0
        .iter()
        .map(|p| {
            ((19595 * u32::from(p[0]) + 38470 * u32::from(p[1]) + 7471 * u32::from(p[2]) + 32768)
                >> 16) as u8
        })
        .collect::<Vec<_>>();
    let mut samples = HashMap::<_, Vec<Mask>>::new();
    for (key, value) in
        ids.into_iter()
            .zip(pixels::glyph_masks(&gray, g.width(), g.height(), &bounds))
    {
        if let Some(v) = value {
            samples.entry(key).or_default().push(v);
        }
    }
    Ok(samples
        .into_iter()
        .map(|(k, mut a)| {
            a.sort_by_key(|v| count(&v.0));
            (k, a.swap_remove(a.len() / 2))
        })
        .collect())
}
/// 形状相近、交并比足够的成对字形才计入字重推断。
fn ratio(target: &Mask, normal: &Mask) -> Option<f64> {
    if !(0.75..=1.33).contains(&(target.1 / normal.1)) {
        return None;
    }
    let common = target
        .0
        .iter()
        .zip(&normal.0)
        .map(|(a, b)| (a & b).count_ones())
        .sum::<u32>();
    let (a, b) = (count(&target.0), count(&normal.0));
    (b > 0 && common * 5 >= 2 * (a + b - common)).then(|| a as f64 / b as f64)
}
/// 在临时副本中只更改已命中的字形字重，复用常规样式计算，原始文档和字形均保持不变。
pub(super) fn styles(
    doc: &PdfDocument,
    index: usize,
    lines: &[Item],
    g: &PdfPageTextGeometry,
) -> Result<Vec<PdfTextStyleLine>> {
    let (keys, samples) = samples(lines, g);
    if samples.len() < 2 {
        return Ok(vec![]);
    }
    let reference = samples.iter().rev().max_by_key(|s| s.1).unwrap();
    let letters = reference
        .2
        .iter()
        .map(|s| s.0.as_bytes()[0])
        .collect::<HashSet<_>>();
    let mut groups = vec![reference];
    groups.extend(samples.iter().filter(|s| {
        s.0 != reference.0
            && keys[s.0].2 == 0
            && s.2
                .iter()
                .filter(|v| letters.contains(&v.0.as_bytes()[0]))
                .count()
                >= 8
    }));
    if groups.len() < 2 {
        return Ok(vec![]);
    }
    let masks = masks(&doc.render_page(index, Some(3.))?, &groups)?;
    let mut bold = HashSet::new();
    for &(id, _, _) in groups.into_iter().skip(1) {
        let ratios = letters
            .iter()
            .filter_map(|&c| ratio(masks.get(&(id, c))?, masks.get(&(reference.0, c))?))
            .collect::<Vec<_>>();
        if ratios.len() >= 8
            && ratios.iter().filter(|&&v| v >= 1.3).count() * 4 >= 3 * ratios.len()
            && median(ratios) >= 1.4
        {
            bold.insert(keys[id]);
        }
    }
    if bold.is_empty() {
        return Ok(vec![]);
    }
    let mut patched = vec![];
    for l in lines
        .iter()
        .filter(|l| l.chars.iter().any(|c| bold.contains(&font(c))))
    {
        let mut p = l.clone();
        for c in &mut p.chars {
            if bold.contains(&font(c)) {
                std::sync::Arc::make_mut(&mut c.font).weight = 700
            }
        }
        patched.push(p)
    }
    inline::detection::styles(&patched, &[])
}
