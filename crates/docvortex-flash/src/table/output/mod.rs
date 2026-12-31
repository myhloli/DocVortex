//! 整页表格、题名及表注在一个操作中生成，只有成功交付的内容可以认领行。
use super::*;
use engine::Native;
use regions::Candidate as Proposal;
use std::collections::BTreeSet;
pub(crate) mod algorithm;
pub(crate) mod header;
mod notes;
mod verify;

/// 首页元信息和摘要共处同一大框，且没有确定内部网格时，保留正文和明确标题。
fn front(s: &mut Source, b: Box4) -> bool {
    if s.page_index != 0 {
        return false;
    }
    let items = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && geo::contains(b, geo::center(l.bbox)))
        .collect::<Vec<_>>();
    let fields = items
        .iter()
        .copied()
        .filter_map(|l| roles::metadata(&l.text).map(|name| (l, name)))
        .collect::<Vec<_>>();
    if fields.iter().map(|p| p.1).collect::<BTreeSet<_>>().len() < 2 {
        return false;
    }
    let em = median(items.iter().map(|l| l.height(l.bbox)).collect());
    let fb = union(fields.iter().map(|v| v.0.bbox));
    let prose = items
        .iter()
        .filter(|l| {
            (l.bbox[0] >= fb[2] + em || l.bbox[2] <= fb[0] - em)
                && roles::metadata(&l.text).is_none()
                && roles::role(&l.text).is_none()
                && (l.text.split_whitespace().count() >= 8
                    || l.text
                        .chars()
                        .filter(|c| ('\u{3400}'..='\u{9fff}').contains(c))
                        .count()
                        >= 12)
        })
        .collect::<Vec<_>>();
    if prose.is_empty() {
        return false;
    }
    let p = union(prose.iter().map(|l| l.bbox));
    if !prose
        .iter()
        .all(|l| (l.bbox[0] - p[0]).abs() <= em || (l.bbox[2] - p[2]).abs() <= em)
        || prose.len() < 3
            && !items.iter().any(|l| {
                roles::role(&l.text) == Some("abstract")
                    && geo::axis_overlap(l.bbox, p, 0, true) >= 0.5
                    && (0.0..=3. * em).contains(&(p[1] - l.bbox[3]))
            })
        || fb[1].max(p[1]) - fb[3].min(p[3]) > em
    {
        return false;
    }
    let mut vertical = false;
    let mut n = 0;
    for d in &s.drawings {
        let [x, y] = geo::center(d.bbox);
        if !geo::contains(b, [x, y]) {
            continue;
        }
        if d.orientation == Orientation::Vertical {
            vertical |= b[0] + em < x && x < b[2] - em
        } else if b[1] + em < y && y < b[3] - em {
            n += 1
        }
    }
    if vertical && n >= 2 {
        return false;
    }
    for l in s
        .lines
        .iter_mut()
        .filter(|l| l.angle == 0 && geo::contains(b, geo::center(l.bbox)))
    {
        if matches!(roles::role(&l.text), Some("metadata" | "abstract")) {
            l.semantic_type = Some("paragraph_title".into());
            l.explicit_section_title = true;
        }
    }
    true
}
/// 水平行沿共同基线扩充，旋转行按局部表体覆盖度扩充，已验证区域严格沿用原成员。
fn projected(s: &Source, c: &Proposal) -> BTreeSet<i64> {
    let mut ids = c.line_indices.clone();
    if c.verification.is_some() {
        return ids;
    }
    if let Some(b) = c.core_bbox {
        ids.extend(
            s.lines
                .iter()
                .filter(|l| geo::contains(b, geo::center(l.bbox)))
                .map(|l| l.source_index),
        )
    }
    let inside = |l: &&Item| l.angle == c.angle && geo::contains(c.bbox, geo::center(l.bbox));
    if c.angle != 0 {
        if let Some(core) = c.core_bbox {
            let b = geo::rotate(c.bbox, s.size, c.angle);
            let p = geo::rotate(core, s.size, c.angle);
            for line in s.lines.iter().filter(inside) {
                let q = line.local(s.size);
                if (b[1]..=b[3]).contains(&geo::center(q)[1])
                    && geo::axis_overlap(q, p, 0, true) >= 0.05
                {
                    ids.insert(line.source_index);
                }
            }
        }
        return ids;
    }
    let boxes = s
        .lines
        .iter()
        .filter(|l| l.angle == 0)
        .map(|l| (l.source_index, l.bbox))
        .collect::<BTreeMap<_, _>>();
    let mut frontier = s
        .lines
        .iter()
        .filter(|l| l.angle == 0 && ids.contains(&l.source_index))
        .collect::<Vec<_>>();
    let mut pending = s
        .lines
        .iter()
        .filter(inside)
        .filter(|l| !ids.contains(&l.source_index))
        .collect::<Vec<_>>();
    while !frontier.is_empty() && !pending.is_empty() {
        let mut next = vec![];
        pending.retain(|l| {
            let b = boxes[&l.source_index];
            if frontier.iter().any(|v| {
                if l.font_signature.is_some()
                    && v.font_signature.is_some()
                    && l.font_signature != v.font_signature
                {
                    return false;
                }
                let p = boxes[&v.source_index];
                lines::merge::aligned(b, l.height(b), p, v.height(p), None)
            }) {
                ids.insert(l.source_index);
                next.push(*l);
                false
            } else {
                true
            }
        });
        frontier = next;
    }
    ids
}

#[derive(Default, Debug)]
pub(crate) struct Blocks {
    pub tables: Vec<Value>,
    pub annotations: Vec<Value>,
    pub claimed: BTreeSet<i64>,
    pub independent: Vec<Box4>,
}
/// 包含原件侧表及有效文字的独立拷贝，字符校准不会改变后续正文使用的原件字形。
fn page(s: &Source, calibrated: &BTreeMap<usize, Box4>) -> PdfTablePage {
    let mut geometry = s.snap.geometry.clone();
    geometry.chars.clone_from(&s.chars);
    if !calibrated.is_empty() {
        for c in &mut geometry.chars {
            if let Some(b) = calibrated.get(&c.char_idx) {
                c.bbox.0 = *b
            }
        }
    }
    PdfTablePage::parts(s.size, geometry, &s.drawings, &s.snap.paths)
}
/// 表题和其他候选已占区域构成恢复前置表头的障碍。
fn header_evidence(
    s: &Source,
    cs: &[Proposal],
    i: usize,
    claimed: &BTreeSet<i64>,
) -> (BTreeSet<i64>, Vec<Box4>) {
    let o = &s.snap.objects;
    let mut obstacles = s
        .images
        .iter()
        .chain(&o.form_bboxes)
        .chain(&o.signature_bboxes)
        .copied()
        .collect::<Vec<_>>();
    let mut protected = claimed.clone();
    for (j, c) in cs.iter().enumerate() {
        if i != j {
            obstacles.push(c.core())
        }
        for a in &c.annotations {
            if i != j || a.kind != "caption" {
                protected.extend(&a.line_indices)
            }
        }
    }
    obstacles.extend(
        cs[i]
            .confirmed
            .iter()
            .map(|v| geo::inverse(v.0, s.size, cs[i].angle)),
    );
    (protected, obstacles)
}
/// 原生表体及前置表头的组合结果。
struct Recovered {
    content: String,
    members: Vec<usize>,
    heading: Option<header::Header>,
}
/// 验证型候选要求所有预期字符精确归属；普通候选允许独立恢复一组表头。
fn recover(
    s: &Source,
    cs: &[Proposal],
    i: usize,
    r: Region,
    fonts: bool,
    ids: &BTreeSet<i64>,
    claimed: &BTreeSet<i64>,
) -> Option<Recovered> {
    let v = cs[i].verification.as_ref();
    let printed = v.is_some_and(|v| v.verified_period_columns > 0);
    let tracks = v
        .and_then(|v| v.verified_grid_tracks.as_ref())
        .map(|(x, y)| (x.as_slice(), y.as_slice()));
    let (mut content, body) = materialize(r, fonts, printed, tracks).ok()??;
    let mut members = vec![];
    if s.roles.diagnostics {
        members.extend(
            body.cells
                .iter()
                .flat_map(|c| c.source_char_indices.iter().copied()),
        )
    }
    let mut heading = None;
    if let Some(v) = v {
        let expected = s
            .lines
            .iter()
            .filter(|l| ids.contains(&l.source_index))
            .flat_map(|l| &l.chars)
            .filter(|c| !c.text.trim().is_empty())
            .map(|c| c.char_idx)
            .collect();
        if !verify::accepts(r, &body, v, &expected) {
            return None;
        }
    } else if let Some(inner) = content.strip_prefix("<table><tbody>") {
        let (protected, obstacles) = header_evidence(s, cs, i, claimed);
        if let Some(head) = header::recover(s, r, &body, &protected, &obstacles, fonts)
            && let Some(prefix) = head.html.strip_suffix("</tbody></table>")
        {
            content = format!("{prefix}{inner}");
            members.extend(&head.members);
            heading = Some(head)
        }
    }
    Some(Recovered {
        content,
        members,
        heading,
    })
}
/// 按置信分从高到低恢复。生效的验收网格和原生网格共享字形层，候选之间不共享临时推断轨道。
pub(crate) fn blocks(
    s: &mut Source,
    cs: &mut [Proposal],
    calibration: &BTreeMap<usize, Box4>,
    #[cfg(feature = "validation")] fixture: Option<&str>,
    #[cfg(feature = "validation")] projection: Option<&str>,
) -> Blocks {
    let mut output = Blocks::default();
    if cs.is_empty() {
        return output;
    }
    let mut calibrated = verify::repairs(s);
    calibrated.extend(calibration);
    let mut page = page(s, &calibrated);
    let mut accepted = vec![];
    let mut order = (0..cs.len()).collect::<Vec<_>>();
    order.sort_by(|&i, &j| cs[j].score.total_cmp(&cs[i].score));
    for i in order {
        if let Some(v) = &cs[i].verification {
            if v.verified_period_dependencies
                .iter()
                .any(|p| !accepted.contains(p))
            {
                continue;
            }
        } else {
            notes::embedded(s, &mut cs[i])
        }
        let c = &cs[i];
        if accepted
            .iter()
            .any(|&b| geo::overlap(c.bbox, b, true) >= 0.5)
        {
            continue;
        }
        let mut notes = notes::collect(s, c);
        let mut ids = projected(s, c);
        ids.extend(
            c.annotations
                .iter()
                .flat_map(|a| a.line_indices.iter().copied()),
        );
        ids.retain(|k| !notes.external.contains(k));
        let mut b = notes.body;
        let fonts = c.preserve_inline_font_styles
            || calibrated
                .values()
                .any(|&p| geo::contains(b, geo::center(p)));
        let original = c.inferred_grid_authoritative.then(|| {
            (
                std::mem::take(&mut page.drawing_lines),
                std::mem::take(&mut page.rectangles),
            )
        });
        let n = page.drawing_lines.len();
        page.drawing_lines.extend_from_slice(&c.inferred_grid);
        let r = Region::new(&page, b, c.angle);
        let result = recover(s, cs, i, r, fonts, &ids, &output.claimed);
        #[cfg(feature = "validation")]
        let result = if let Some(html) = fixture {
            Some(Recovered {
                content: html.to_owned(),
                members: vec![],
                heading: None,
            })
        } else {
            result
        };
        page.drawing_lines.truncate(n);
        if let Some((rules, rectangles)) = original {
            page.drawing_lines = rules;
            page.rectangles = rectangles
        }
        let (content, members) = if let Some(result) = result.filter(|v| !v.content.is_empty()) {
            if let Some(h) = result.heading {
                let mut trimmed = c.clone();
                notes::trim(s, &mut trimmed, &h.lines);
                notes = notes::collect(s, &trimmed);
                ids.extend(h.lines);
                b = h.bbox;
            }
            (result.content, result.members)
        } else {
            if c.verification.is_some() || front(s, b) {
                continue;
            }
            let mut plain = project_pdf_spatial_text(&s.chars, b, c.angle, false, true);
            #[cfg(feature = "validation")]
            if let Some(text) = projection {
                plain = text.to_string()
            }
            if c.confirmed.is_empty()
                && let Some(code) = algorithm::project(&s.chars, b, c.angle, &plain)
            {
                plain = code
            }
            if plain.trim().is_empty() {
                continue;
            }
            let members = if s.roles.diagnostics {
                selected(&s.chars, b, None)
                    .into_iter()
                    .filter_map(|v| tagged::glyph(v.0))
                    .collect()
            } else {
                vec![]
            };
            (plain, members)
        };
        let mut block = json!({"type":"table","bbox":b,"angle":c.angle,"content":content});
        if s.roles.diagnostics {
            tagged::retain(
                &mut block,
                members.into_iter().filter(|&v| v < u32::MAX as usize),
            )
        }
        if !c.confirmed.is_empty() {
            block["_confirmed_table_caption_rows"] = json!(c.confirmed)
        }
        if let Some(v) = &c.verification {
            if v.verified_period_columns != 0 {
                block["_verified_period_table"] = Value::Bool(true)
            }
            if v.verified_region_columns != 0 {
                output.independent.push(b)
            }
        }
        output.tables.push(block);
        output.annotations.extend(notes.blocks);
        accepted.push(c.bbox);
        output.claimed.extend(ids);
        output.claimed.extend(notes.external);
    }
    for list in [&mut output.tables, &mut output.annotations] {
        list.sort_by(|a, b| {
            let pos = |v: &Value| {
                (
                    v["bbox"][1].as_f64().unwrap(),
                    v["bbox"][0].as_f64().unwrap(),
                )
            };
            pos(a).partial_cmp(&pos(b)).unwrap()
        })
    }
    output
}
