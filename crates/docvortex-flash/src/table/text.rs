//! 从表内原字恢复排版方向、视觉行和用于候选分栏的紧凑词元。
use super::*;
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Glyph {
    pub glyph_id: usize,
    pub source_index: usize,
    pub text: String,
    pub bbox: Box4,
    pub visual_row: usize,
    pub explicit_space_before: bool,
    pub explicit_break_before: bool,
    pub writing_angle: Option<i32>,
    pub advance_bbox: Option<Box4>,
    pub origin: Option<Size>,
    pub calibrated_connector: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Token {
    pub text: String,
    pub bbox: Box4,
    pub glyph_ids: Vec<usize>,
    pub source_char_indices: Vec<usize>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Row {
    pub row_index: usize,
    pub bbox: Box4,
    pub tokens: Vec<Token>,
    pub glyph_ids: Vec<usize>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Text {
    pub glyphs: Vec<Glyph>,
    pub rows: Vec<Row>,
    pub median_glyph_width: f64,
    pub median_glyph_height: f64,
}
/// 角度与整表方向相减后，只有在十分之一度内的直角方向才可用于单元排版。
fn writing_angle(radians: f64, angle: i32) -> Option<i32> {
    let relative = (radians.to_degrees().rem_euclid(360.) - angle as f64).rem_euclid(360.);
    let cardinal = ((relative / 90.).round_ties_even() as i32 * 90) % 360;
    (((relative - cardinal as f64 + 180.).rem_euclid(360.) - 180.).abs() <= 0.1).then_some(cardinal)
}
/// 基线以下面积占主导且有足够高度时，纠正半周反向的独立字形。
fn adjusted(g: &Glyph) -> Option<i32> {
    let a = g.writing_angle?;
    let Some(p) = g.origin.filter(|_| a != 0) else {
        return Some(a);
    };
    let Some(reference) = g
        .advance_bbox
        .or_else(|| g.text.chars().any(alnum).then_some(g.bbox))
    else {
        return Some(a);
    };
    let b = geo::rotate(reference, [0.; 2], a);
    let y = geo::rotate_point(p, [0.; 2], a)[1];
    let (above, below) = (y - b[1], b[3] - y);
    if above >= -0.1 * height(b)
        && below > 0.
        && below >= 2. * above
        && below - above >= 0.4 * height(b)
    {
        Some((a + 180) % 360)
    } else {
        Some(a)
    }
}
/// 继承显式空格和软换行，并将同一字形的原点、墨迹框与排版框转到一致方向。
fn pending(region: Region, members: Vec<(&Char, Option<Box4>)>) -> Vec<Glyph> {
    let b = region.bbox;
    let a = region.angle;
    let size = [width(b), height(b)];
    let mut out = vec![];
    let mut space = false;
    let mut newline = false;
    for (c, local) in members {
        let s = c.text.as_str();
        if s.is_empty() {
            continue;
        }
        if matches!(s, "\r" | "\n") {
            space = false;
            newline = true;
            continue;
        }
        if s.chars().all(ucd::is_space) {
            if !newline {
                space = true
            }
            continue;
        }
        let text = normalize(s);
        let Some(bbox) = local else { continue };
        if text.chars().all(ucd::is_space) || height(bbox) < 0.5 && !text.chars().any(han) {
            continue;
        }
        let writing_angle = writing_angle(c.writing_angle, a);
        let advance_bbox = writing_angle
            .and_then(|_| geo::normalize(c.loose_bbox.flatten(), false))
            .and_then(|v| kernel::local_box(v, b, a));
        let origin = c
            .origin
            .filter(|v| v.iter().all(|x| x.is_finite()))
            .map(|[x, y]| geo::rotate_point([x - b[0], y - b[1]], size, a));
        out.push(Glyph {
            glyph_id: out.len(),
            source_index: c.char_idx,
            text,
            bbox,
            visual_row: 0,
            explicit_space_before: space,
            explicit_break_before: newline,
            writing_angle,
            advance_bbox,
            origin,
            calibrated_connector: false,
        });
        space = false;
        newline = false;
    }
    out
}
pub(super) type Part = (String, Option<usize>);
/// 重建行内空格，旋转单元依据两个排版框的水平净空，普通单元还保留较短行高。
pub(super) fn line_parts(glyphs: &[&Glyph], h: f64, cell_angle: Option<i32>) -> Vec<Part> {
    let Some(&first) = glyphs.first() else {
        return vec![];
    };
    let mut parts = vec![(first.text.clone(), Some(first.source_index))];
    let mut prev = first;
    for &g in &glyphs[1..] {
        let mut gap = g.bbox[0] - prev.bbox[2];
        let mut scale = h;
        if cell_angle.is_some_and(|a| a != 0) {
            gap = g.advance_bbox.unwrap_or(g.bbox)[0] - prev.advance_bbox.unwrap_or(prev.bbox)[2]
        } else if cell_angle == Some(0)
            && let Some((l, r)) = prev.advance_bbox.zip(g.advance_bbox)
            && r[0] >= l[0]
        {
            let diff = r[0] - l[2];
            scale = height(r).min(height(l));
            if diff >= gap {
                scale = scale.min(h)
            }
            gap = diff;
        }
        let left = prev.text.chars().next_back();
        let right = g.text.chars().next();
        let space = g.explicit_space_before
            || !g.explicit_break_before
                && gap > (scale * 0.2).max(0.6)
                && left
                    .into_iter()
                    .chain(right)
                    .all(|c| !han(c) && ucd::is_printable(c));
        if space && !prev.text.ends_with(' ') {
            parts.push((" ".to_owned(), None))
        }
        parts.push((g.text.clone(), Some(g.source_index)));
        prev = g;
    }
    parts
}
/// 一行内按中位字宽和行高切开大间隔，保留每个紧凑词元的来源索引。
pub(super) fn tokenize(glyphs: &[Glyph], ids: &[usize], w: f64, h: f64) -> Vec<Token> {
    let split = (2. * w).max(0.7 * h).max(2.);
    ids.chunk_by(|&a, &b| glyphs[b].bbox[0] - glyphs[a].bbox[2] <= split)
        .filter_map(|group| {
            let members = group.iter().map(|&i| &glyphs[i]).collect::<Vec<_>>();
            let text = line_parts(&members, h, None)
                .into_iter()
                .map(|(s, _)| s)
                .collect::<String>();
            (!text.is_empty()).then(|| Token {
                text,
                bbox: union(members.iter().map(|x| x.bbox)),
                glyph_ids: group.to_vec(),
                source_char_indices: members.iter().map(|x| x.source_index).collect(),
            })
        })
        .collect()
}
/// 优先执行版面分行，只在墨迹能证实错误合行时更新纵向几何并重新分行。
pub(super) fn build(region: Region, members: Vec<(&Char, Option<Box4>)>) -> Option<Text> {
    let mut glyphs = pending(region, members);
    if glyphs.is_empty() {
        return None;
    }
    let w = median(glyphs.iter().map(|g| width(g.bbox)).collect()).max(0.1);
    let median_h =
        |glyphs: &[Glyph]| median(glyphs.iter().map(|g| height(g.bbox)).collect()).max(0.1);
    let group = |glyphs: &[Glyph], h| {
        kernel::visual_rows(
            glyphs.iter().map(|g| g.bbox).collect(),
            (0..glyphs.len()).collect(),
            h,
        )
    };
    let mut h = median_h(&glyphs);
    let mut grouped = group(&glyphs, h)?;
    let calibrated = ink::calibrate(region, &mut glyphs, &grouped, h);
    if calibrated {
        h = median_h(&glyphs);
        grouped = group(&glyphs, h)?
    }
    let mut rows = Vec::with_capacity(grouped.len());
    for (i, ids) in grouped.into_iter().enumerate() {
        for &id in &ids {
            let g = &mut glyphs[id];
            g.visual_row = i;
            g.writing_angle = adjusted(g);
            g.calibrated_connector = calibrated
                && g.text.chars().count() == 1
                && g.text
                    .chars()
                    .next()
                    .is_some_and(|c| ucd::category(c) == "Pc")
        }
        rows.push(Row {
            row_index: i,
            bbox: union(ids.iter().map(|&i| glyphs[i].bbox)),
            tokens: tokenize(&glyphs, &ids, w, h),
            glyph_ids: ids,
        })
    }
    Some(Text {
        glyphs,
        rows,
        median_glyph_width: w,
        median_glyph_height: h,
    })
}
