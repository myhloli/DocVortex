//! 多个相邻、带独立标签的填充面按图形处理，最终认领前再次核对段落与标题的完整归属。
use super::*;
#[derive(Debug)]
pub(crate) struct Region {
    pub bbox: Box4,
    pub members: Vec<Item>,
}
/// 已描边的面可直接使用，其他填充面需要同段数且位置相同的独立轮廓。
fn faces(s: &Source, em: f64) -> Vec<Box4> {
    let mut outlines = HashMap::new();
    let mut fills = vec![];
    for p in &s.snap.paths {
        if p.form_depth != 0
            || !p.rectangle_bboxes.is_empty()
            || p.segment_count < 6
            || side(p.bbox) < 2. * em
        {
            continue;
        }
        if p.fill_visible {
            fills.push(p)
        } else if p.stroke_visible {
            outlines
                .entry(p.segment_count)
                .or_insert_with(Vec::new)
                .push(p.bbox)
        }
    }
    if fills.len() < 4 {
        return vec![];
    }
    for boxes in outlines.values_mut() {
        boxes.sort_by(|a, b| a.partial_cmp(b).unwrap())
    }
    let t = 0.15 * em;
    fills
        .into_iter()
        .filter_map(|p| {
            let b = p.bbox;
            if p.stroke_visible {
                return Some(b);
            }
            let choices = outlines.get(&p.segment_count)?;
            let start = choices.partition_point(|r| r[0] < b[0] - t);
            choices[start..]
                .iter()
                .take_while(|r| r[0] <= b[0] + t)
                .find(|r| r.iter().zip(b).all(|(a, b)| (a - b).abs() <= t))
                .map(|&r| geo::union_pair(b, r))
        })
        .collect()
}
/// 进入区域的每行标签都要完整落在至少一个面内，只有独占的字母标签才投票。
fn labels<'a>(b: Box4, faces: &[Box4], lines: &[&'a Item]) -> Option<Vec<&'a Item>> {
    let mut owners = HashSet::new();
    let mut members = vec![];
    for &l in lines {
        if geo::overlap(l.bbox, b, false) <= 0.08 {
            continue;
        }
        if l.angle != 0 || width(l.bbox) > 7. * l.height(l.bbox) || annotations::strong(&l.text) {
            return None;
        }
        let mut ids = faces
            .iter()
            .enumerate()
            .filter(|&(_, &r)| geo::overlap(l.bbox, r, false) >= 0.98);
        let i = ids.next()?.0;
        if ids.next().is_none() && l.text.chars().any(ucd::is_alpha) {
            owners.insert(i);
        }
        members.push(l)
    }
    (owners.len() >= 4 && owners.len() * 2 >= faces.len()).then_some(members)
}
/// 紧邻且未被其他实体隔开的表题优先保留其下方表体。
fn competes(b: Box4, captions: &[Box4], occupied: &[Box4], em: f64) -> bool {
    captions.iter().any(|&r| {
        if !(0.0..=3. * em).contains(&(b[1] - r[3])) || geo::axis_overlap(b, r, 0, true) < 0.65 {
            return false;
        }
        let gap = [b[0].max(r[0]), r[3], b[2].min(r[2]), b[1]];
        !occupied.iter().any(|&c| geo::overlap(gap, c, false) >= 0.3)
    })
}
/// 候选由可见行和全页行双重确认，保留精简的源行供后续装配检查。
pub(super) fn detect(
    s: &Source,
    visible: &[&Item],
    mut occupied: Vec<Box4>,
    em: f64,
    all: Option<&[&Item]>,
    taken: &Ids,
) -> Vec<Region> {
    if s.snap.paths.len() < 4 || visible.len() < 4 {
        return vec![];
    }
    let faces = faces(s, em);
    if faces.len() < 4 {
        return vec![];
    }
    let groups = kernel::isolated_path_groups(&faces, em / 2.);
    let mut out = vec![];
    let area = s.size[0] * s.size[1];
    occupied.extend(&s.images);
    occupied.extend(&s.snap.objects.signature_bboxes);
    let captions = regions::captions(s, em);
    for ids in groups {
        if ids.len() < 4 {
            continue;
        }
        let parts = ids.iter().map(|&i| faces[i]).collect::<Vec<_>>();
        let b = union(parts.iter().copied()).unwrap();
        if side(b) < 5. * em
            || geo::area(b) > 0.28 * area
            || occupied.iter().any(|&r| geo::overlap(b, r, true) >= 0.25)
            || parts.iter().enumerate().any(|(i, &r)| {
                parts[i + 1..]
                    .iter()
                    .any(|&z| geo::overlap(r, z, true) > 0.65)
            })
            || competes(b, &captions, &occupied, em)
            || labels(b, &parts, visible).is_none()
        {
            continue;
        }
        let Some(items) = labels(b, &parts, all.unwrap_or(visible)) else {
            continue;
        };
        if items.iter().any(|l| {
            taken.contains(&l.source_index)
                || !matches!(l.semantic_type.as_deref(), None | Some("header" | "footer"))
        }) {
            continue;
        }
        let members = items
            .into_iter()
            .map(|l| {
                let mut line = l.clone();
                line.chars = vec![];
                line
            })
            .collect();
        out.push(Region { bbox: b, members })
    }
    out
}
/// 丢弃水印时防止将占满底色面板的连续正文当成图例。
pub(super) fn prose(s: &Source, candidate: Box4, lines: &[&Item], em: f64) -> bool {
    for &b in s
        .snap
        .paths
        .iter()
        .filter(|p| p.fill_visible && p.form_depth == 0)
        .flat_map(|p| &p.rectangle_bboxes)
    {
        if width(b) < 13. * em
            || height(b) < 3.5 * em
            || (b[0] - candidate[0]).abs() > em
            || (b[2] - candidate[2]).abs() > em
            || geo::overlap(b, candidate, false) < 0.9
        {
            continue;
        }
        if s.snap.paths.iter().any(|p| {
            p.rectangle_bboxes.is_empty()
                && p.segment_count >= 2
                && side(p.bbox) >= 2. * em
                && geo::overlap(p.bbox, b, false) >= 0.8
                && !(p.stroke_visible
                    && !p.fill_visible
                    && p.segment_count == 5
                    && p.bbox.iter().zip(b).all(|(a, v)| (a - v).abs() <= 0.2 * em))
        }) {
            continue;
        }
        let mut rows = lines
            .iter()
            .filter(|l| {
                l.angle == 0
                    && l.font_signature.is_some()
                    && width(l.bbox) >= 0.72 * width(b)
                    && geo::overlap(l.bbox, b, false) >= 0.95
                    && re!(r"[A-Za-z]{2,}").find_iter(&l.text).count() >= 5
            })
            .collect::<Vec<_>>();
        rows.sort_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]));
        if rows.windows(3).any(|win| {
            win.windows(2).all(|p| {
                let (a, b) = (p[0].bbox, p[1].bbox);
                p[0].font_signature == p[1].font_signature
                    && (a[0] - b[0]).abs() <= 0.3 * em
                    && (a[2] - b[2]).abs() <= 0.55 * em
                    && (0.85 * em..=1.65 * em).contains(&(b[1] - a[1]))
            })
        }) {
            return true;
        }
    }
    false
}
/// 在段落组装后逐行核对一一归属。任一重叠标题、缺行或内容变化都会保留原有块。
pub(crate) fn materialize(
    blocks: &mut Vec<Assembled>,
    regions: &[Region],
    size: Size,
    layout: bool,
) -> Result<()> {
    'regions: for region in regions {
        let expected = region
            .members
            .iter()
            .map(|l| (l.source_index, l))
            .collect::<BTreeMap<_, _>>();
        let mut removed = HashSet::new();
        let mut used = Ids::new();
        for (i, block) in blocks.iter().enumerate() {
            let b = bbox(&block.value);
            if geo::overlap(b, region.bbox, true) <= 0. {
                continue;
            }
            if !matches!(
                block.value["type"].as_str(),
                Some("text" | "header" | "footer" | "paragraph_title")
            ) || block.members.is_empty()
                || geo::overlap(b, region.bbox, false) < 0.98
            {
                continue 'regions;
            }
            for l in &block.members {
                let Some(original) = expected.get(&l.source_index) else {
                    continue 'regions;
                };
                if !used.insert(l.source_index)
                    || l.structural_title
                    || l.explicit_section_title
                    || l.title_band_id.is_some()
                    || !l
                        .text
                        .chars()
                        .filter(|&c| !ucd::is_space(c))
                        .eq(original.text.chars().filter(|&c| !ucd::is_space(c)))
                    || geo::overlap(l.bbox, original.bbox, true) < 0.9
                {
                    continue 'regions;
                }
            }
            removed.insert(i);
        }
        if used.len() == expected.len() {
            let mut value = json!({"type":"image","content":content(&region.members.iter().collect::<Vec<_>>(),size,false)?,"bbox":region.bbox,"angle":0});
            lines::retain_members(&mut value, region.members.iter(), layout);
            let mut ids = 0..;
            blocks.retain(|_| !removed.contains(&ids.next().unwrap()));
            blocks.push(Assembled {
                value,
                members: vec![],
            })
        }
    }
    Ok(())
}
