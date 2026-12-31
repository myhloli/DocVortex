//! 既有语义、带编号题名、来源和斜体图注候选；脚注允许回溯紧邻的定义行。
use super::*;
/// 无编号的斜体短注须紧贴唯一一张大图，并与后面长正文有明显间隔。
fn italic(i: usize, blocks: &[Assembled]) -> bool {
    let p = &blocks[i];
    let Some(b) = original(p) else { return false };
    let fonts = p.array("_font_signatures");
    if p.direction() != 0
        || fonts.is_empty()
        || p.count() != 1
        || !fonts.iter().all(|f| {
            f.as_array().is_some_and(|v| v.len() == 2) && f[1].as_i64().is_some_and(|n| n & 64 != 0)
        })
        || !(4..=24).contains(&re!(r"[A-Za-z]+").find_iter(p.text()).count())
    {
        return false;
    }
    let h = line_height(p, [0.; 2]);
    let images = blocks
        .iter()
        .filter(|p| p.kind() == "image")
        .filter_map(original)
        .filter(|a| {
            width(*a) >= 10. * h
                && depth(*a) >= 8. * h
                && (0.0..=0.75 * h).contains(&(b[1] - a[3]))
                && (b[0] - a[0]).abs() <= 0.75 * h
                && b[2] <= a[2] + 0.5 * h
        });
    if images.count() != 1 {
        return false;
    }
    blocks
        .iter()
        .enumerate()
        .filter_map(|(j, v)| {
            if j == i || v.kind() != "text" {
                return None;
            }
            let a = original(v)?;
            (a[1] >= b[3]
                && (a[0] - b[0]).abs() <= h
                && re!(r"[A-Za-z]+").find_iter(v.text()).nth(14).is_some())
            .then_some(a[1])
        })
        .reduce(f64::min)
        .is_some_and(|y| y - b[3] >= 1.5 * h)
}
/// 图下强来源之前的连续定义共享脚注归属，不越过字号、左缘或编号变化。
fn preceding(blocks: &[Assembled], anchor: &Assembled, kinds: &mut Kinds) {
    let Some(b) = original(anchor) else { return };
    let h = line_height(anchor, [0.; 2]);
    let Some(image) = blocks
        .iter()
        .rev()
        .filter(|p| p.kind() == "image")
        .filter_map(original)
        .filter(|&a| {
            (0.0..=6. * h).contains(&(b[1] - a[3]))
                && (a[0] - 0.25 * width(a)..=a[2]).contains(&b[0])
        })
        .max_by(|a, b| a[3].total_cmp(&b[3]))
    else {
        return;
    };
    let mut lower = b[1];
    let mut ids = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            if kinds.contains_key(&i) || v.kind() != "text" || v.direction() != 0 {
                return None;
            }
            let a = original(v)?;
            (a[1] >= image[3] - 0.25 * h && a[3] <= lower + 0.25 * h).then_some((i, a))
        })
        .collect::<Vec<_>>();
    ids.sort_by(|a, b| b.1[3].total_cmp(&a.1[3]));
    for (i, a) in ids {
        let p = &blocks[i];
        if lower - a[3] > 1.5 * h
            || (a[0] - b[0]).abs() > h
            || !re!(r"^[A-Za-z][A-Za-z0-9 -]{0,30}\s*(?:=|:)\s*\S").is_match(p.text())
            || !(0.85 * h..=1.15 * h).contains(&line_height(p, [0.; 2]))
            || a[2] > image[2] + 0.25 * width(image)
            || anchor.font_conflict(p)
            || strong(p.text())
        {
            break;
        }
        kinds.insert(i, Footnote);
        lower = a[1];
    }
}
/// 初始候选只依赖页面证据，尚未确认父图前不改变正文类型。
pub(super) fn collect(blocks: &[Assembled]) -> Kinds {
    let mut kinds = Kinds::new();
    for (i, p) in blocks.iter().enumerate() {
        let kind = match p.kind() {
            "caption" => Caption,
            "footnote" => Footnote,
            "text" | "paragraph_title" if strong(p.text()) => Caption,
            "text" if strong_note(p.text()) => Footnote,
            "text" if italic(i, blocks) => Caption,
            _ => continue,
        };
        kinds.insert(i, kind);
    }
    for (i, kind) in kinds.clone() {
        let p = &blocks[i];
        if kind == Footnote && p.direction() == 0 && strong_note(p.text()) {
            preceding(blocks, p, &mut kinds)
        }
    }
    kinds
}
