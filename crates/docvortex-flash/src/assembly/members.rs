//! 跨块恢复成员时保留原始分栏证据，避免循环归并后丢失真实栏沟。
use super::{merge::*, *};
/// 行高与字形中心按当前原始成员统计。
pub(super) fn typical(ls: &[Item]) -> f64 {
    median(ls.iter().map(|l| l.height(l.bbox)).collect())
}
/// 去重后按墨迹中心聚合视觉行，同文只差空白时保留旧版拼写。
pub(crate) fn reassemble(ls: &[Item], previous: &str) -> String {
    let unique = ls
        .iter()
        .map(|l| (l.source_index, l))
        .collect::<indexmap::IndexMap<_, _>>();
    let mut ordered = unique.into_values().collect::<Vec<_>>();
    let key = |l: &Item| [cy(l.ink()), l.bbox[0]];
    ordered.sort_by(|a, b| key(a).partial_cmp(&key(b)).unwrap());
    let mut groups = Vec::<Vec<&Item>>::new();
    for l in ordered {
        if let Some(row) = groups.last_mut() {
            let center = median(row.iter().map(|l| cy(l.ink())).collect());
            let h = l
                .height(l.ink())
                .max(median(row.iter().map(|v| v.height(v.bbox)).collect()));
            if (cy(l.ink()) - center).abs() <= 0.55 * h {
                row.push(l);
                continue;
            }
        }
        groups.push(vec![l]);
    }
    let rebuilt = join(groups.into_iter().map(|mut row| {
        row.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
        let mut content = row[0].text.clone();
        for w in row.windows(2) {
            let (p, q) = (w[0], w[1]);
            if p.bbox[2] >= q.bbox[0]
                && p.text
                    .chars()
                    .next_back()
                    .is_some_and(|c| ucd::is_alpha(c) || ucd::is_numeric(c))
                && re!(r"^\[\d+\]").is_match(&q.text)
            {
                content.push_str(&q.text)
            } else {
                content = join([&content, &q.text])
            }
        }
        content
    }));
    let visible = |c: &char| !ucd::is_space(*c);
    if !previous.is_empty()
        && previous
            .chars()
            .filter(visible)
            .eq(rebuilt.chars().filter(visible))
    {
        previous.to_owned()
    } else {
        rebuilt
    }
}
/// 只有全部接缝的源行和文本匹配并且重新组段恰好产生一段，才接回被上下标切断的段落。
pub(crate) fn seams(
    blocks: &mut Vec<Assembled>,
    rows: &page::script::Seams,
    mut build: impl FnMut(&[Item]) -> Result<Vec<Assembled>>,
) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut original = (0..blocks.len()).map(Some).collect::<Vec<_>>();
    for n in 0..blocks.len() {
        let Some(i) = original.iter().position(|&k| k == Some(n)) else {
            continue;
        };
        let p = &blocks[i];
        if p.kind() != "text" || p.members.len() < 2 {
            continue;
        }
        for (j, q) in blocks.iter().enumerate() {
            if i == j || q.kind() != "text" || p.members.len() != q.members.len() {
                continue;
            }
            let Some(joined) = p
                .members
                .iter()
                .zip(&q.members)
                .map(|(a, b)| {
                    rows.get(&(
                        a.source_index,
                        a.text.clone(),
                        b.source_index,
                        b.text.clone(),
                    ))
                    .cloned()
                })
                .collect::<Option<Vec<_>>>()
            else {
                continue;
            };
            if joined
                .iter()
                .any(|l| (l.bbox[0] - joined[0].bbox[0]).abs() > 0.5 * l.effective_height)
            {
                continue;
            }
            let mut v = build(&joined)?;
            if v.len() == 1 && v[0].kind() == "text" {
                blocks[i] = v.pop().unwrap();
                blocks.remove(j);
                original[i] = None;
                original.remove(j);
                break;
            }
        }
    }
    Ok(())
}
/// 未完句、编号续排和页内公式续行允许在边界接近时连接。
fn adjacent(p: &Assembled, q: &Assembled, h: f64) -> bool {
    let (a, b) = (p.bbox(), q.bbox());
    let text = p.text().trim_end();
    let lower = q.text().chars().next().is_some_and(ucd::is_lower);
    let g = b[1] - a[3];
    if (text.ends_with('-') && lower
        || text.starts_with(['•', '●', '▪']) && text.ends_with([':', '：']))
        && (0.0..=1.5 * h).contains(&g)
    {
        return true;
    }
    if q.flag("_protected_hard_break_before") {
        return false;
    }
    if re!(r"^\d{1,2}[.]\s").is_match(text)
        && (0.5 * h..=4. * h).contains(&(b[0] - a[0]))
        && (0.0..=h).contains(&g)
    {
        return true;
    }
    if lower
        && !text.ends_with(['.', '!', '?', '。', '！', '？'])
        && (a[0] - b[0]).abs() <= h
        && g.abs() <= h
        && (!p.array("_inline_math_regions").is_empty()
            || p.flag(CONTEXT)
            || p.members.iter().any(|l| l.paragraph_formula_context))
    {
        return true;
    }
    if q.flag(CONTEXT)
        && (a[0] - b[0]).abs() <= 0.5 * h
        && (a[2] - b[2]).abs() <= 0.5 * h
        && text.chars().next_back().is_some_and(ucd::is_alpha)
        && let Some(tail) = p
            .members
            .iter()
            .rev()
            .max_by(|x, y| x.ink()[1].total_cmp(&y.ink()[1]))
            .and_then(|l| l.ink_bbox)
    {
        return q.members.iter().any(|l| {
            l.ink_bbox.is_some_and(|ink| {
                (ink[0] - a[0]).abs() <= 0.5 * h
                    && (tail[2] - a[2]).abs() <= 0.5 * h
                    && (0.0..=0.5 * h).contains(&(ink[1] - tail[3]))
                    && q.text().starts_with(&l.text)
                    && l.text.chars().any(|c| ucd::category(c) == "Sm")
            })
        });
    }
    false
}
/// 由单个或两个字母组成的窄前缀可仅凭宿主多字体证据接回。
fn prefix(a: &Assembled, b: &Assembled, h: f64) -> bool {
    let (narrow, host) = if width(a.bbox()) <= width(b.bbox()) {
        (a, b)
    } else {
        (b, a)
    };
    let (x, y) = (narrow.bbox(), host.bbox());
    narrow.members.len() == 1
        && width(x) <= 1.5 * h
        && (0.0..=1.5 * h).contains(&(y[0] - x[2]))
        && (y[1]..=y[3]).contains(&cy(x))
        && host.array("_font_signatures").len() >= 2
        && re!(r"^[^\W\d_]{1,2}$").is_match(narrow.text().trim())
}
/// 在廉价的组件屏障之后才比较两端实际字形，跨栏连接另需墨迹紧邻。
fn connected(
    p: &Assembled,
    q: &Assembled,
    size: Size,
    layouts: &BTreeMap<i32, layout::Layout>,
) -> bool {
    let (a, b) = (p.bbox(), q.bbox());
    let late = if b[1] >= a[1] { q } else { p };
    if late.flag("_geometry_break_before")
        || (late.flag("_explicit_break_before") || late.flag("_rule_break_before"))
            && !p
                .array("_visual_row_ids")
                .iter()
                .any(|v| q.array("_visual_row_ids").contains(v))
    {
        return false;
    }
    let h = typical(&p.members);
    let near = adjacent(p, q, h);
    if !near && a[3].min(b[3]) <= a[1].max(b[1])
        || geo::axis_overlap(a, b, 0, true) < 0.75 && !prefix(p, q, h)
        || p.value["_reference_group"] != q.value["_reference_group"]
        || !near && p.value["_hanging_indent_group"] != q.value["_hanging_indent_group"]
    {
        return false;
    }
    near || p.members.iter().any(|l| {
        q.members.iter().any(|r| {
            if l.angle != r.angle {
                return false;
            }
            let (x, y) = (l.ink(), r.ink());
            let h = l.height(x).max(r.height(y));
            let gap = (x[0] - y[2]).max(y[0] - x[2]);
            gap <= 5. * h
                && geo::axis_overlap(x, y, 1, true) >= 0.25
                && (gap <= 0.5 * h
                    || !layouts[&l.angle]
                        .separated(geo::rotate(x, size, l.angle), geo::rotate(y, size, r.angle)))
        })
    })
}
/// 先合并文献和首页机构，再反复取第一对相接的正文块，重新生成有序内容。
pub(crate) fn overlapping(blocks: Vec<Assembled>, size: Size) -> Vec<Assembled> {
    let mut refs = BTreeMap::<i64, Vec<usize>>::new();
    for (i, b) in blocks.iter().enumerate() {
        if let Some(k) = b.value["_reference_group"].as_i64() {
            refs.entry(k).or_default().push(i);
        }
    }
    let members = blocks
        .iter()
        .flat_map(|b| &b.members)
        .cloned()
        .collect::<Vec<_>>();
    let layouts = members
        .iter()
        .map(|l| l.angle)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|a| (a, layout::evidence(&members, size, a, &[])))
        .collect::<BTreeMap<_, _>>();
    let mut changes = Merges::default();
    for indices in refs.values() {
        let mut v = group(&blocks, indices, false);
        v.value["content"] = json!(reassemble(&v.members, v.text()));
        changes.insert(indices, v);
    }
    let mut blocks = changes.finish(blocks);
    loop {
        let eligible = |b: &Assembled| b.kind() == "text" && !b.members.is_empty();
        let best = blocks.iter().enumerate().find_map(|(i, p)| {
            if !eligible(p) {
                return None;
            }
            blocks.iter().enumerate().skip(i + 1).find_map(|(j, q)| {
                (eligible(q) && connected(p, q, size, &layouts)).then_some((i, j))
            })
        });
        let Some((i, j)) = best else { return blocks };
        let mut merged = group(&blocks, &[i, j], false);
        let (a, b) = (width(blocks[i].bbox()), width(blocks[j].bbox()));
        let heights = merged.members.iter().map(|l| l.height(l.bbox));
        if a.min(b) < 0.4 * a.max(b)
            && heights.clone().fold(f64::INFINITY, f64::min) < 0.85 * heights.fold(0., f64::max)
        {
            merged.value[CONTEXT] = json!(true);
        }
        merged.value["content"] = json!(reassemble(&merged.members, merged.text()));
        blocks[i] = merged;
        blocks.remove(j);
    }
}

/// 以小写字母开头且整段均被句尾认领时，允许回接物理上紧邻的未完句。
pub(crate) fn predecessor(
    blocks: &[Assembled],
    touched: &[usize],
    sources: &Sources,
    host: &Item,
) -> Option<usize> {
    let y = host.baseline?;
    if !host.text.chars().next().is_some_and(ucd::is_lower)
        || !touched
            .iter()
            .any(|&i| blocks[i].kind() == "paragraph_title")
        || touched
            .iter()
            .flat_map(|&i| &blocks[i].members)
            .any(|l| !sources.contains(&l.source_index))
    {
        return None;
    }
    let h = host.effective_height;
    let min = *sources.first()?;
    blocks.iter().position(|b| {
        b.kind() == "text"
            && b.members
                .iter()
                .rev()
                .max_by_key(|l| l.source_index)
                .is_some_and(|l| {
                    l.source_index.checked_add(1) == Some(min)
                        && l.baseline
                            .is_some_and(|v| (0.8 * h..=1.9 * h).contains(&(y - v)))
                        && (b.bbox()[0] - host.bbox[0]).abs() <= 0.5 * h
                        && (l.bbox[2] - host.bbox[2]).abs() <= h
                        && b.text()
                            .trim_end()
                            .chars()
                            .next_back()
                            .is_some_and(ucd::is_alpha)
                })
    })
}
/// 页内三角句尾的片段只有在成员闭合且不包入第三块时才合并，并同步更新两套逐行框。
pub(crate) fn terminals(blocks: &mut Vec<Assembled>, rows: &page::terminal::Rows) {
    for (sources, host) in rows {
        let mut ids = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, b)| {
                (matches!(b.kind(), "text" | "paragraph_title")
                    && b.members.iter().any(|l| sources.contains(&l.source_index)))
                .then_some(i)
            })
            .collect::<Vec<_>>();
        let members = ids.iter().flat_map(|&i| &blocks[i].members);
        let present = members.clone().map(|l| l.source_index).collect::<Sources>();
        if !sources.is_subset(&present)
            || !members.clone().any(|l| l.text.trim() == "▲")
            || present.last() > sources.last()
        {
            continue;
        }
        if let Some(k) = predecessor(blocks, &ids, sources, host) {
            ids.push(k);
            ids.sort_unstable();
        }
        let mut merged = group(blocks, &ids, false);
        if blocks.iter().enumerate().any(|(i, b)| {
            !ids.contains(&i)
                && geo::overlap(b.bbox(), merged.bbox(), false) >= 0.9
                && ids
                    .iter()
                    .all(|&j| geo::overlap(b.bbox(), blocks[j].bbox(), false) < 0.85)
        }) {
            continue;
        }
        merged.value["type"] = json!("text");
        merged.members = ids
            .iter()
            .flat_map(|&i| &blocks[i].members)
            .filter(|l| !sources.contains(&l.source_index))
            .cloned()
            .collect();
        merged.members.push(host.clone());
        merged.value["content"] = json!(reassemble(&merged.members, ""));
        for key in ["_local_line_bboxes", "_local_output_line_bboxes"] {
            if ids
                .iter()
                .any(|&i| blocks[i].members.len() != blocks[i].array(key).len())
            {
                continue;
            }
            let mut kept = vec![];
            let mut owned = vec![];
            for &i in &ids {
                for (l, v) in blocks[i].members.iter().zip(blocks[i].array(key)) {
                    if sources.contains(&l.source_index) {
                        owned.extend(bounds(v))
                    } else {
                        kept.push(v.clone())
                    }
                }
            }
            kept.push(json!(union(owned)));
            merged.value[key] = Value::Array(kept);
        }
        blocks[ids[0]] = merged;
        for &i in ids[1..].iter().rev() {
            blocks.remove(i);
        }
    }
}
