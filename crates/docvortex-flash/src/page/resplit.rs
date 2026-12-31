//! 按修复后的字符横坐标重新识别跨栏行。所有样式或链接都以来源字形和归一化字符区间为准。
use super::*;
use docvortex_core::text_pipeline::clean_pdf_text;
#[derive(Clone)]
pub(crate) struct Split {
    pub source: Item,
    pub members: Vec<Item>,
}
pub(crate) type Mapping = BTreeMap<i64, Split>;
/// 汇总非回车换行标记，保持连字原来的字符跨度。
pub(crate) fn cleaned<'a>(tokens: impl IntoIterator<Item = &'a Char>) -> String {
    clean_pdf_text(
        &tokens
            .into_iter()
            .map(|c| c.text.as_str())
            .collect::<String>(),
        false,
        true,
    )
}
/// 在转正的空间中拆开间距较大的字形，保留原行的纵向几何信息。
pub(crate) fn runs(
    l: &mut Item,
    size: Size,
    visual: &BTreeMap<usize, Box4>,
    vertical: Option<Box4>,
) -> Result<Vec<Item>> {
    let tokens = l
        .chars
        .iter()
        .filter(|c| !matches!(c.text.as_str(), "\r" | "\n"))
        .collect::<Vec<_>>();
    let flags = tokens
        .iter()
        .map(|c| {
            u8::from(lines::printable(&c.text))
                | (u8::from(!c.text.is_empty() && c.text.chars().all(ucd::is_space)) << 1)
        })
        .collect::<Vec<_>>();
    let boxes = tokens.iter().map(|c| Some(c.bbox.0)).collect();
    let overrides = tokens
        .iter()
        .zip(&flags)
        .map(|(c, v)| {
            if v & 1 != 0 {
                visual.get(&c.char_idx).copied()
            } else {
                None
            }
        })
        .collect();
    let ranges = geo::visual_runs(boxes, overrides, flags, size, l.angle);
    if ranges.is_empty() {
        let text = clean_pdf_text(&l.text, false, true);
        if text.is_empty() {
            return Ok(vec![]);
        }
        l.text = text;
        let b = l.local(size);
        l.effective_height = (b[3] - b[1]).max(0.1);
        return Ok(vec![l.clone()]);
    }
    let mut result = vec![];
    for (i, &(a, z, b)) in ranges.iter().enumerate() {
        let Some(mut b) = b else { continue };
        let slice = &tokens[a..z];
        let text = cleaned(slice.iter().copied());
        if text.is_empty() {
            continue;
        }
        if let Some(v) = vertical {
            let local = geo::rotate(b, size, l.angle);
            let y = geo::rotate(v, size, l.angle);
            b = geo::inverse([local[0], y[1], local[2], y[3]], size, l.angle)
        }
        let mut run = Item::new(
            text,
            b,
            l.angle,
            -1,
            slice.iter().map(|&c| c.clone()).collect(),
        );
        run.visual_row_id = l.visual_row_id;
        run.run_index = i;
        run.split_from_row = ranges.len() > 1;
        run.formula_candidate_only = l.formula_candidate_only;
        run.fill(size)?;
        result.push(run)
    }
    Ok(result)
}
/// 仅两段分别充分落入左右栏时才接受重切，避免拆分页边文字、标题和缩进行。
pub(crate) fn split(
    lines: Vec<Item>,
    size: Size,
    visual: &BTreeMap<usize, Box4>,
    mut next: i64,
) -> Result<(Vec<Item>, Mapping)> {
    let mut map = Mapping::new();
    if visual.is_empty() {
        return Ok((lines, map));
    }
    let mut output = Vec::with_capacity(lines.len());
    for mut line in lines {
        let b = line.local(size);
        let [w, h] = if matches!(line.angle, 90 | 270) {
            [size[1], size[0]]
        } else {
            size
        };
        let y = geo::center(b)[1];
        if line.semantic_type.is_some() || b[2] - b[0] < 0.45 * w || y < 0.07 * h || y > 0.93 * h {
            output.push(line);
            continue;
        }
        let vertical = line.bbox;
        let mut members = runs(&mut line, size, visual, Some(vertical))?;
        if members.len() != 2 {
            output.push(line);
            continue;
        }
        let (mut a, mut z) = (members[0].local(size), members[1].local(size));
        if a[0] > z[0] {
            std::mem::swap(&mut a, &mut z)
        }
        if a[2] - a[0] < 0.15 * w
            || z[2] - z[0] < 0.15 * w
            || z[0] - a[2] < 0.02 * w
            || a[2] > 0.52 * w
            || z[0] < 0.48 * w
        {
            output.push(line);
            continue;
        }
        for (i, m) in members.iter_mut().enumerate() {
            m.source_index = if i == 0 {
                line.source_index
            } else {
                next += 1;
                next - 1
            };
            m.visual_row_id = line.visual_row_id;
            m.run_index = line.run_index + i;
            m.source_bbox = Some(m.bbox);
            m.baseline = line.baseline;
            m.geometry_state = line.geometry_state.clone();
            m.geometry_confidence = line.geometry_confidence;
            m.split_y_candidate = line.split_y_candidate;
            m.em_height = if line.em_height != 0. {
                line.em_height
            } else {
                m.effective_height
            };
            m.split_from_row = true;
            m.preserve_split_boundary = line.preserve_split_boundary;
            m.semantic_type = line.semantic_type.clone();
            m.formula_candidate_only = line.formula_candidate_only;
            m.style_scale_repaired = line.style_scale_repaired;
        }
        output.extend(members.iter().cloned());
        map.insert(
            line.source_index,
            Split {
                source: line,
                members,
            },
        );
    }
    output.sort_by_key(|l| (l.key(), l.source_index));
    Ok((output, map))
}
/// 从唯一字符编号恢复非空片段，所有片段连续且恰好分割原始证据时方可继承。
fn segments<'a>(text: &str, split: &'a Split) -> Option<Vec<(&'a Item, usize, usize, String)>> {
    let mut spans = vec![];
    let mut ids = HashMap::new();
    let mut full = String::new();
    let mut cursor = 0;
    for c in inline::ordered(&split.source).iter() {
        let t = inline::normalize(&c.text);
        if t.is_empty() {
            continue;
        }
        let range = (cursor, cursor + t.chars().count());
        cursor = range.1;
        if ids.insert(c.char_idx, range).is_some() {
            return None;
        }
        spans.push(range);
        full.push_str(&t);
    }
    if full != text {
        return None;
    }
    let mut members = split.members.iter().collect::<Vec<_>>();
    members.sort_by_key(|l| (l.run_index, l.source_index));
    let chars = text.chars().collect::<Vec<_>>();
    let mut result = vec![];
    let mut used = vec![];
    for l in members {
        let mut a = usize::MAX;
        let mut z = 0;
        let mut n = 0;
        let mut value = String::new();
        for c in inline::ordered(l).iter() {
            let t = inline::normalize(&c.text);
            if t.is_empty() {
                continue;
            }
            let &(start, end) = ids.get(&c.char_idx)?;
            if chars[start..end].iter().copied().ne(t.chars()) {
                return None;
            }
            a = a.min(start);
            z = z.max(end);
            n += end - start;
            value.push_str(&t);
            used.push((start, end));
        }
        if n == 0 || n != z - a || chars[a..z].iter().copied().ne(value.chars()) {
            return None;
        }
        result.push((l, a, z, value))
    }
    used.sort_unstable();
    (used == spans).then_some(result)
}
/// 对齐未拆行的几何框，并从原行区间分配字体与链接。映射不安全时保留粗粒度证据。
pub(crate) fn realign(
    styles: &mut Vec<PdfTextStyleLine>,
    links: &mut Vec<PdfTextLinkLine>,
    boxes: &BTreeMap<i64, Box4>,
    map: &Mapping,
) {
    for mut l in std::mem::take(styles) {
        let Some(split) = map.get(&l.source_index) else {
            if let Some(&b) = boxes.get(&l.source_index) {
                l.bbox = b
            }
            styles.push(l);
            continue;
        };
        let Some(runs) = segments(&l.text, split) else {
            log::warn!(
                "Keep coarse PDF style evidence after an unsafe resplit mapping: source_index={}, text={:?}",
                l.source_index,
                l.text
            );
            styles.push(l);
            continue;
        };
        for (m, a, z, text) in runs {
            let ranges = l
                .style_ranges
                .iter()
                .filter_map(|r| {
                    let start = r.start.max(a);
                    let end = r.end.min(z);
                    (start < end).then(|| PdfTextStyleRange {
                        start: start - a,
                        end: end - a,
                        styles: r.styles.clone(),
                    })
                })
                .collect();
            styles.push(PdfTextStyleLine {
                bbox: m.bbox,
                text,
                style_ranges: ranges,
                source_index: m.source_index,
            })
        }
    }
    for mut l in std::mem::take(links) {
        let Some(split) = map.get(&l.source_index) else {
            if let Some(&b) = boxes.get(&l.source_index) {
                l.bbox = b
            }
            links.push(l);
            continue;
        };
        let Some(runs) = segments(&l.text, split) else {
            log::warn!(
                "Keep coarse PDF link evidence after an unsafe resplit mapping: source_index={}, text={:?}",
                l.source_index,
                l.text
            );
            links.push(l);
            continue;
        };
        for (m, a, z, text) in runs {
            let ranges = l
                .link_ranges
                .iter()
                .filter_map(|r| {
                    let start = r.start.max(a);
                    let end = r.end.min(z);
                    (start < end).then(|| PdfTextLinkRange {
                        start: start - a,
                        end: end - a,
                        target: r.target.clone(),
                    })
                })
                .collect::<Vec<_>>();
            if !ranges.is_empty() {
                links.push(PdfTextLinkLine {
                    bbox: m.bbox,
                    text,
                    link_ranges: ranges,
                    source_index: m.source_index,
                })
            }
        }
    }
}
/// 文档内新行索引从本页最大已用编号之后开始。
pub(crate) fn following(lines: &[Item]) -> i64 {
    lines.iter().map(|l| l.source_index).max().unwrap_or(-1) + 1
}
/// 仅对未被容器认领的文字开放纵向裁剪，并保留整页原始行供后续角色判定。
pub(super) fn unclaimed(
    s: &mut Source,
    plan: &geometry::Plan,
    taken: &BTreeSet<i64>,
) -> Result<(Vec<Item>, i64)> {
    for l in &mut s.lines {
        if !taken.contains(&l.source_index) {
            plan.apply(s.page_index, std::slice::from_mut(l), true)
        }
    }
    let next = following(&s.lines);
    let visual = plan
        .chars
        .range((s.page_index, 0)..=(s.page_index, usize::MAX))
        .map(|(&(_, i), r)| (i, r.layout_bbox))
        .collect();
    let lines = s
        .lines
        .iter()
        .filter(|l| !taken.contains(&l.source_index))
        .cloned()
        .collect();
    let (lines, changes) = split(lines, s.size, &visual, next)?;
    if !s.styles.is_empty() || !s.links.is_empty() {
        let boxes = s.lines.iter().map(|l| (l.source_index, l.bbox)).collect();
        realign(&mut s.styles, &mut s.links, &boxes, &changes);
    }
    let next = next.max(following(&lines));
    Ok((lines, next))
}
