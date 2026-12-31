//! 已认领的公式仍可在邻行、三角句尾或行内分式的证据更强时回归段落。
use super::*;
/// 位于段落上方且未触及下方分式的完整等式可以保持独立。
fn upper<'a>(ms: &[&'a Item], hosts: &[&Item]) -> Option<&'a Item> {
    let top = hosts.iter().map(|l| l.ink()[1]).reduce(f64::min)?;
    let &first = ms.iter().min_by(|a, b| a.ink()[1].total_cmp(&b.ink()[1]))?;
    let b = first.ink();
    if !first.text.nfkc().any(|c| c == '=') || b[3] >= top - 0.5 * first.height(first.bbox) {
        return None;
    }
    let rest = union(
        ms.iter()
            .filter(|&&l| !std::ptr::eq(l, first))
            .map(|l| l.ink()),
    )?;
    (b[3] < rest[1]
        && hosts.iter().any(|l| l.bbox[2] <= rest[0] + 2.)
        && hosts.iter().any(|l| l.bbox[0] >= rest[2] - 2.))
    .then_some(first)
}
/// 跨越两条独立正文基线的图式不能在回填后继续把这两条正文连接。
fn crosses(ls: &[Item], ids: &Claimed, hosts: &[&Item]) -> bool {
    let top = hosts.iter().map(|l| l.ink()[1]).reduce(f64::max).unwrap();
    let bottom = hosts.iter().map(|l| l.ink()[3]).reduce(f64::min).unwrap();
    let right = hosts.iter().map(|l| l.bbox[0]).reduce(f64::max).unwrap();
    let left = hosts.iter().map(|l| l.bbox[0]).reduce(f64::min).unwrap();
    top >= bottom
        && right - left <= hosts[0].height(hosts[0].bbox)
        && ls.iter().any(|l| {
            ids.contains(&l.source_index)
                && hosts
                    .iter()
                    .all(|s| geo::axis_overlap(l.ink(), s.ink(), 1, true) >= 0.5)
        })
}
/// 不带编号的算式若与可见正文相邻，则解除独立认领。上方括注和分支条件不构成正文宿主。
pub(super) fn hosts(
    ls: &mut [Item],
    p: &Options,
    blocks: &mut Vec<Value>,
    used: &mut Claimed,
    accepted: Vec<bool>,
) -> Result<Vec<bool>> {
    let mut kept = vec![];
    for (v, full) in std::mem::take(blocks).into_iter().zip(accepted) {
        let mut ids = sources(&v);
        let b = output(&v);
        let mut hosts = ls
            .iter()
            .filter(|l| {
                let k = l.source_index;
                !ids.contains(&k)
                    && !p
                        .branches
                        .and_then(|a| a.get(&k))
                        .is_some_and(|(x, y, _)| ids.contains(x) && ids.contains(y))
                    && l.angle == angle(&v)
                    && !used.contains(&k)
                    && l.ink_bbox.is_some()
                    && geo::axis_overlap(b, l.ink(), 1, true) >= 0.25
                    && gap(b, l.bbox, 0) <= 3. * l.height(l.bbox)
                    && roles::prose(&l.text, 3)
                    && !re!(r"(?i)^(?:and|or|where|which implies)$")
                        .is_match(l.text.trim_matches(ucd::is_space))
            })
            .collect::<Vec<_>>();
        if !hosts.is_empty() && ids.len() > 1 {
            let labels = ls
                .iter()
                .filter(|l| {
                    ids.contains(&l.source_index)
                        && re!(r"^(?:[−－-]?\d+\s+)?[(（][A-Za-zＡ-Ｚａ-ｚ]{1,3}[)）]$")
                            .is_match(l.text.trim_matches(ucd::is_space))
                })
                .map(Item::ink)
                .collect::<Vec<_>>();
            hosts.retain(|l| {
                !labels
                    .iter()
                    .any(|&s| s[3] < l.ink()[1] && (b[0]..=b[2]).contains(&cx(s)))
            })
        }
        if ids.is_empty()
            || hosts.is_empty()
            || content(&v).contains("\\tag{")
            || v["_spatial_display_band"] == true
        {
            blocks.push(v);
            kept.push(full);
            continue;
        }
        if ids.len() > 1 {
            let ms = ls
                .iter()
                .filter(|l| ids.contains(&l.source_index))
                .collect::<Vec<_>>();
            if let Some(l) = upper(&ms, &hosts)
                && let Some(display) =
                    block(&[(l, l.ink())], p.size, l.angle, l.source_index, true)?
            {
                blocks.push(display);
                kept.push(false);
                ids.remove(&l.source_index);
            }
        }
        used.retain(|i| !ids.contains(i));
        let split = crosses(ls, &ids, &hosts);
        for l in ls.iter_mut().filter(|l| ids.contains(&l.source_index)) {
            l.paragraph_formula_context = !split;
            l.formula_candidate_only = false;
            l.compact_formula_cluster = false
        }
    }
    Ok(kept)
}
/// 按实际字墨重新建立二维簇，不用宽松的原生行框代替墨迹。
fn physical<'a>(ls: &[&'a Item]) -> Vec<Row<'a>> {
    ls.iter()
        .enumerate()
        .map(|(i, &line)| {
            let b = line.ink();
            Row {
                line,
                b,
                i,
                h: line.height(b),
            }
        })
        .collect()
}
/// 从完整三角句尾中移除误认领的公式；可作为前缀的同排短片段随句尾一同恢复。
pub(super) fn terminal(
    ls: &[Item],
    blocks: &mut Vec<Value>,
    used: &mut Claimed,
    paragraphs: &mut Vec<Item>,
    rows: &page::terminal::Rows,
    size: Size,
) -> Result<()> {
    let by = ls
        .iter()
        .map(|l| (l.source_index, l))
        .collect::<HashMap<_, _>>();
    for (ids, host) in rows {
        if !ids.iter().all(|i| by.contains_key(i)) {
            continue;
        }
        let mut prefix = vec![];
        let mut extra = vec![];
        let mut changed = false;
        for v in std::mem::take(blocks) {
            if !members(&v).any(|k| ids.contains(&k)) {
                blocks.push(v);
                continue;
            }
            changed = true;
            let rest = members(&v)
                .filter(|k| !ids.contains(k))
                .filter_map(|k| by.get(&k).copied())
                .collect::<Vec<_>>();
            if rest.is_empty() {
                continue;
            }
            if rest.iter().all(|l| {
                l.bbox[2] <= host.bbox[0] + host.effective_height
                    && geo::axis_overlap(l.bbox, host.bbox, 1, true) >= 0.45
            }) {
                prefix.extend(rest);
                continue;
            }
            if let Some(next) = block(&pairs(&physical(&rest)), size, angle(&v), -1, true)? {
                extra.push(next)
            }
        }
        if !changed {
            continue;
        }
        blocks.extend(extra);
        paragraphs.retain(|l| !ids.contains(&l.source_index));
        let host = if prefix.is_empty() {
            host.clone()
        } else {
            prefix.push(host);
            let rows = physical(&prefix);
            let h = host.effective_height;
            let mut out =
                lines::merge::fuse(&rows, h, false, lines::merge::paired(&rows, h)?, size)?;
            out.layout_glyph_ranges = lines::combined(vec![], prefix);
            out.paragraph_terminal = true;
            out.paragraph_formula_context = true;
            out
        };
        used.extend(ids.iter().copied());
        paragraphs.push(host)
    }
    Ok(())
}
/// 只允许无其他文字和表格阻隔的唯一三角标志跟随折行小公式。
fn triangle<'a>(
    ls: &'a [Item],
    ids: &[i64],
    used: &Claimed,
    b: Box4,
    right: f64,
    h: f64,
    barriers: &[Box4],
) -> Option<&'a Item> {
    let mut markers = ls.iter().filter(|l| {
        !used.contains(&l.source_index)
            && l.text.trim_matches(ucd::is_space) == "▲"
            && l.angle == 0
            && (l.bbox[2] - right).abs() <= h
            && l.bbox[0] >= b[2]
            && geo::axis_overlap(l.ink(), b, 1, true) >= 0.8
    });
    let (Some(m), None) = (markers.next(), markers.next()) else {
        return None;
    };
    (!lines::merge::crosses(b, m.bbox, barriers)
        && !ls.iter().any(|l| {
            !std::ptr::eq(l, m)
                && !ids.contains(&l.source_index)
                && (b[2]..m.bbox[0]).contains(&l.bbox[0])
                && geo::axis_overlap(l.ink(), b, 1, true) >= 0.4
        }))
    .then_some(m)
}
/// 未编号的小公式若位于同一基线或紧随正文换行，合为行内内容并追踪字形。
pub(super) fn inline(
    ls: &[Item],
    blocks: &mut Vec<Value>,
    used: &mut Claimed,
    barriers: &[Box4],
    size: Size,
    rules: &[PdfDrawingLine],
) -> Result<Vec<Item>> {
    let mut result = vec![];
    if blocks.is_empty() {
        return Ok(result);
    }
    let body = ls
        .iter()
        .filter(|l| l.angle == 0 && !used.contains(&l.source_index) && substantial(&l.text))
        .collect::<Vec<_>>();
    if body.is_empty() {
        return Ok(result);
    }
    let layout = layout::evidence(body.iter().copied(), size, 0, barriers);
    let by = ls
        .iter()
        .map(|l| (l.source_index, l))
        .collect::<HashMap<_, _>>();
    'blocks: for v in std::mem::take(blocks) {
        let ids = members(&v).collect::<Vec<_>>();
        if ids.is_empty() || angle(&v) != 0 || content(&v).contains("\\tag{") {
            blocks.push(v);
            continue;
        }
        let b = output(&v);
        let h = layout.em.max(median(
            ids.iter().map(|k| by[k].height(by[k].bbox)).collect(),
        ));
        let lane = layout
            .lanes
            .iter()
            .find(|l| (l.left - h..=l.right + h).contains(&cx(b)));
        let [left, right] = lane.map_or_else(
            || cluster::fractions::corridor(&layout, b),
            |l| [l.left, l.right],
        );
        if height(b) > 2.2 * h || width(b) > 0.45 * (right - left) {
            blocks.push(v);
            continue;
        }
        for &l in &body {
            if used.contains(&l.source_index) {
                continue;
            }
            let a = l.ink();
            let same = gap(b, a, 0) <= 2.5 * h
                && geo::axis_overlap(b, a, 1, true) >= 0.45
                && (cy(b) - cy(a)).abs() <= 0.65 * h;
            let wrap = lane.is_some()
                && (b[0] - left).abs() <= 0.75 * h
                && a[2] >= right - 2. * h
                && a[0] <= left + 2. * h
                && b[1] > a[3]
                && b[1] - a[3] <= 1.2 * h
                && !l
                    .text
                    .trim_end_matches(ucd::is_space)
                    .ends_with(['.', '!', '?', '。', '！', '？', ':', '：']);
            if !(same || wrap)
                || lines::merge::crosses(a, b, barriers)
                || layout.separated(a, b)
                    && !(same
                        && layout.rows.iter().any(|s| {
                            (cy(s.b) - cy(a)).abs() <= 8. * h
                                && s.b[0] <= a[2] - 3. * h
                                && s.b[2] >= b[2] - h
                        }))
            {
                continue;
            }
            let items = ids
                .iter()
                .map(|k| {
                    let mut m = by[k].clone();
                    m.paragraph_formula_context = true;
                    m.title_suppressed = true;
                    m.formula_candidate_only = false;
                    m.compact_formula_cluster = false;
                    m
                })
                .collect::<Vec<_>>();
            let mut ms = items.iter().collect::<Vec<_>>();
            let rows = physical(&ms);
            let mut merged =
                lines::merge::fuse(&rows, h, false, lines::merge::paired(&rows, h)?, size)?;
            merged.text = sentences::inline(&rows, rules, size)?;
            if same {
                merged.layout_glyph_ranges = lines::combined(vec![], ms.iter().copied());
                let rows = [
                    Row {
                        line: l,
                        b: a,
                        i: 0,
                        h: l.height(a),
                    },
                    Row {
                        line: &merged,
                        b,
                        i: 1,
                        h: merged.height(b),
                    },
                ];
                let mut m =
                    lines::merge::fuse(&rows, h, false, lines::merge::paired(&rows, h)?, size)?;
                m.text = lines::visual_row(pairs(&rows), size)?;
                merged = m;
                ms.push(l);
                used.insert(l.source_index);
            } else if let Some(tag) = triangle(ls, &ids, used, b, right, h, barriers) {
                merged.text.push_str(" ▲");
                merged.bbox = geo::union_pair(merged.bbox, tag.bbox);
                merged.ink_bbox = Some(geo::union_pair(merged.ink_bbox.unwrap_or(b), tag.ink()));
                merged.paragraph_terminal = true;
                ms.push(tag);
                used.insert(tag.source_index);
            }
            merged.layout_glyph_ranges = lines::combined(vec![], ms);
            merged.paragraph_formula_context = true;
            merged.title_suppressed = true;
            merged.semantic_type = None;
            result.push(merged);
            continue 'blocks;
        }
        blocks.push(v)
    }
    Ok(result)
}
