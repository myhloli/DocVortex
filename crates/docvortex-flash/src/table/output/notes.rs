//! 表体内嵌注释和表外题名共享文字行身份。只在标注确实可输出时才将它移出表体。
use super::*;
use docvortex_common::content::text::merge_text_line_contents;
use docvortex_core::text_pipeline::clean_pdf_text;
type Entry<'a> = (&'a Item, Box4);
/// 移除补回表头已经接管的文字，剩余部分优先使用注释自己的行框。
pub(super) fn trim(s: &Source, c: &mut Proposal, ids: &BTreeSet<i64>) {
    c.annotations.retain_mut(|a| {
        if ids.is_disjoint(&a.line_indices) {
            return true;
        }
        a.line_indices.retain(|i| !ids.contains(i));
        if a.line_indices.is_empty() {
            return false;
        }
        a.line_bboxes = s
            .lines
            .iter()
            .filter(|l| a.line_indices.contains(&l.source_index))
            .map(|l| {
                (
                    l.source_index,
                    a.line_bboxes
                        .get(&l.source_index)
                        .copied()
                        .unwrap_or(l.bbox),
                )
            })
            .collect();
        a.bbox = union(a.line_bboxes.values().copied());
        true
    })
}
/// 三条以上横线后的长表注有同侧续行，且下方没有内部网格时可单独输出。
pub(super) fn embedded(s: &Source, c: &mut Proposal) {
    if c.angle != 0 || c.annotations.iter().any(|a| a.kind == "footnote") {
        return;
    }
    let b = c.core();
    let mut members = s
        .lines
        .iter()
        .filter(|l| {
            l.bbox[0] >= b[0] - 2.
                && l.bbox[2] <= b[2] + 2.
                && (b[1]..=b[3]).contains(&geo::center(l.bbox)[1])
        })
        .collect::<Vec<_>>();
    let mut ys = s
        .drawings
        .iter()
        .filter(|d| {
            d.orientation == Orientation::Horizontal
                && geo::axis_overlap(d.bbox, b, 0, true) >= 0.8
                && (b[1]..=b[3]).contains(&d.bbox[1])
        })
        .map(|d| d.bbox[1])
        .collect::<Vec<_>>();
    if ys.len() < 3 {
        return;
    }
    ys.sort_by(f64::total_cmp);
    members.sort_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]));
    for first in &members {
        if !regions::notes::explicit(&first.text) || width(first.bbox) < 0.6 * width(b) {
            continue;
        }
        let em = first.height(first.bbox);
        let at = ys.partition_point(|&v| v <= first.bbox[1] + 0.1 * em);
        if at < 3
            || first.bbox[1] - ys[at - 1] > 1.5 * em
            || ys.iter().any(|&y| first.bbox[3] < y && y < b[3] - em)
        {
            continue;
        }
        let notes = members
            .iter()
            .copied()
            .filter(|v| v.bbox[1] >= first.bbox[1] - 0.2 * em)
            .collect::<Vec<_>>();
        if notes.len() < 2 || notes.iter().any(|v| (v.bbox[0] - first.bbox[0]).abs() > em) {
            continue;
        }
        let note = regions::Annotation::from_lines("footnote", notes).unwrap();
        c.line_indices.retain(|id| !note.line_indices.contains(id));
        c.annotations.push(note);
        c.core_bbox = Some([b[0], b[1], b[2], ys[at - 1]]);
        return;
    }
}
/// 短标题转为横跨整行的不同字号或字体时，重新建立视觉段落。
fn splits(a: Entry, b: Entry, w: f64, left: f64) -> bool {
    let ((p, u), (q, v)) = (a, b);
    let (h, k) = (p.height(u), q.height(v));
    let em = h.max(k);
    let changed = p.font_signature.is_some()
        && q.font_signature.is_some()
        && p.font_coverage >= 0.6
        && q.font_coverage >= 0.75
        && !p.same_family(q);
    let x = if p.em_height != 0. { p.em_height } else { h };
    let y = if q.em_height != 0. { q.em_height } else { k };
    width(u) <= 0.45 * w
        && width(v) >= 0.75 * w
        && v[0] - left <= 3. * em
        && (-0.25 * em..=0.75 * em).contains(&(v[1] - (u[1] + h)))
        && (changed || x.max(y) / x.min(y).max(0.1) >= 1.25)
}
/// 每个可读段落保留文字框、局部墨迹、字体族集合和启用时的源字形区间。
fn blocks(s: &Source, angle: i32, a: &regions::Annotation) -> Vec<Value> {
    let mut rows = s
        .lines
        .iter()
        .filter(|l| a.line_indices.contains(&l.source_index))
        .map(|l| (l, geo::rotate(l.bbox, s.size, angle)))
        .collect::<Vec<_>>();
    rows.sort_by_key(|(l, _)| l.source_index);
    let w = rows.iter().map(|v| width(v.1)).fold(0., f64::max);
    let left = rows.iter().map(|v| v.1[0]).fold(f64::INFINITY, f64::min);
    let mut out = vec![];
    for group in rows.chunk_by(|&x, &y| !splits(x, y, w, left)) {
        let content = merge_text_line_contents(
            group
                .iter()
                .map(|(l, _)| clean_pdf_text(&l.text, false, true))
                .filter(|v| !v.is_empty()),
        );
        if content.is_empty() {
            continue;
        }
        let mut repaired = false;
        let local = group
            .iter()
            .map(|&(l, p)| {
                if let Some(t) = l.tight_output(s.size) {
                    repaired = true;
                    geo::rotate(t, s.size, angle)
                } else {
                    p
                }
            })
            .collect::<Vec<_>>();
        let b = union(group.iter().map(|(l, _)| {
            a.line_bboxes
                .get(&l.source_index)
                .copied()
                .unwrap_or(l.bbox)
        }));
        let mut block = json!({"type":a.kind,"bbox":b,"angle":angle,"content":content,
            "_local_line_bboxes":group.iter().map(|v|v.1).collect::<Vec<_>>(),
            "_local_output_line_bboxes":local,"_output_bbox_repaired":repaired,
            "_line_heights":group.iter().map(|(l,p)|l.height(*p)).collect::<Vec<_>>(),
            "_font_signatures":group.iter().filter(|(l,_)|l.font_coverage>=0.5).filter_map(|(l,_)|l.font_signature.as_ref()).collect::<BTreeSet<_>>(),"_table_annotation_complete":true});
        lines::retain_members(&mut block, group.iter().map(|v| v.0), s.roles.diagnostics);
        out.push(block)
    }
    out
}
pub(super) struct Notes {
    pub blocks: Vec<Value>,
    pub external: BTreeSet<i64>,
    pub body: Box4,
}
/// 注释无法单独输出时，把原始范围交还表体，避免落字丢失。
pub(super) fn collect(s: &Source, c: &Proposal) -> Notes {
    let mut annotations = c
        .annotations
        .iter()
        .map(|a| (a, geo::rotate(a.bbox, s.size, c.angle)))
        .collect::<Vec<_>>();
    annotations.sort_by(|(a, p), (b, q)| {
        (p[1], p[0], &a.kind)
            .partial_cmp(&(q[1], q[0], &b.kind))
            .unwrap()
    });
    let mut out = Notes {
        blocks: vec![],
        external: BTreeSet::new(),
        body: c.core(),
    };
    for (a, _) in annotations {
        let v = blocks(s, c.angle, a);
        if v.is_empty() {
            out.body = geo::union_pair(out.body, a.bbox)
        } else {
            out.blocks.extend(v);
            out.external.extend(&a.line_indices)
        }
    }
    if out.blocks.is_empty() {
        out.body = c.bbox
    }
    out
}
