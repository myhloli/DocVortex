//! 分段条件、定义域和上标重音只有唯一归属并且不扩张到相邻公式时才能并入。
use super::*;
/// 以逗号起始的短变量范围需要运算标志，连续自然语言词不作为定义域。
fn suffix(s: &str) -> bool {
    s.chars().count() <= 48
        && re!(r"[=∈≤≥≠…]|\.\.\.").is_match(s)
        && re!(r"^,\s*[\p{L}\p{Nl}\p{No}][\p{L}\p{N}_\s=∈≤≥≠….,+\-−()\[\]{}]*$").is_match(s)
        && !re!(r"[A-Za-z]{3,}|\b[A-Za-z]+\s+[A-Za-z]+\b").is_match(s)
}
/// 只在候选和公式之间没有表格、其他文字或分栏边界时合并。
pub(crate) fn suffixes(
    ls: &[Item],
    blocks: &mut [Value],
    used: &mut Claimed,
    tables: &[Box4],
    size: Size,
) {
    if blocks.is_empty() {
        return;
    }
    let starts = ls
        .iter()
        .filter(|l| {
            l.angle == 0
                && l.semantic_type.is_none()
                && !used.contains(&l.source_index)
                && l.text.trim_start_matches(ucd::is_space).starts_with(',')
        })
        .collect::<Vec<_>>();
    if starts.is_empty() {
        return;
    }
    let layout = layout::evidence(
        ls.iter().filter(|l| roles::prose(&l.text, 3)),
        size,
        0,
        tables,
    );
    for l in starts {
        if used.contains(&l.source_index) {
            continue;
        }
        let mut parts = vec![l];
        if l.text.trim_matches(ucd::is_space) == "," {
            let Some(t) = ls
                .iter()
                .filter(|t| {
                    t.bbox[0] >= l.bbox[2] && geo::axis_overlap(t.bbox, l.bbox, 1, true) >= 0.5
                })
                .min_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]))
            else {
                continue;
            };
            if t.angle != 0
                || t.semantic_type.is_some()
                || used.contains(&t.source_index)
                || t.bbox[0] - l.bbox[2] > 2. * height(t.bbox)
            {
                continue;
            }
            parts.push(t)
        }
        let text = parts
            .iter()
            .map(|l| l.text.trim_matches(ucd::is_space))
            .collect::<Vec<_>>()
            .join(" ");
        if !suffix(&text) {
            continue;
        }
        let b = union(parts.iter().map(|l| l.bbox)).unwrap();
        let mut owners = blocks.iter().enumerate().filter_map(|(i, v)| {
            let core = output(v);
            if angle(v) != 0
                || members(v).next().is_none()
                || content(v).contains("\\tag{")
                || !(-0.1..=height(b)).contains(&(b[0] - core[2]))
                || geo::axis_overlap(core, b, 1, true) < 0.5
                || layout.separated(core, b)
            {
                return None;
            }
            let band = [core[2], b[1], b[2], b[3]];
            if tables.iter().any(|&t| intersects(t, band)) {
                return None;
            }
            let ids = members(v)
                .chain(parts.iter().map(|l| l.source_index))
                .collect::<Claimed>();
            (!ls.iter()
                .any(|l| !ids.contains(&l.source_index) && intersects(l.ink(), band)))
            .then_some(i)
        });
        let (Some(i), None) = (owners.next(), owners.next()) else {
            continue;
        };
        let v = &mut blocks[i];
        v["content"] = json!(format!("{} {text}", content(v)));
        v["_tight_output_bbox"] = json!(
            parts
                .iter()
                .fold(output(v), |b, l| geo::union_pair(b, l.ink()))
        );
        v["bbox"] = json!(geo::union_pair(bbox(v), b));
        for t in &parts {
            v["_formula_members"]
                .as_array_mut()
                .unwrap()
                .push(json!(t.source_index));
            used.insert(t.source_index);
        }
        lines::retain_members(
            v,
            parts.iter().copied(),
            parts.iter().any(|l| !l.layout_glyph_ranges.is_empty()),
        )
    }
}
/// 遇到另一条分段条件时要求上下对齐且第一分支已有唯一逗号，返回删除同伴后的主块位置。
fn branch(
    i: usize,
    l: &Item,
    tail: &str,
    blocks: &mut Vec<Value>,
    ls: &[Item],
    b: Box4,
) -> Option<usize> {
    if !matches!(
        l.text
            .trim_matches(ucd::is_space)
            .trim_end_matches(['.', ','])
            .to_lowercase()
            .as_str(),
        "otherwise" | "else"
    ) {
        return None;
    }
    let (before, after) = content(&blocks[i]).split_once(tail)?;
    if before.matches(',').count() != 1 {
        return None;
    }
    let h = l.height(l.bbox);
    let ink = l.ink();
    let mut peers = blocks.iter().enumerate().filter(|(j, v)| {
        *j != i
            && members(v).count() == 1
            && re!(r"(?i)^(?:if|for|where)\s+[^,;\n]+$")
                .is_match(content(v).trim_matches(ucd::is_space))
            && intersects(b, output(v))
    });
    let (Some((j, v)), None) = (peers.next(), peers.next()) else {
        return None;
    };
    let a = output(v);
    let dy = ink[1] - a[3];
    if (a[0] - ink[0]).abs() > 0.5 * h || dy <= 0. || dy > 2. * h {
        return None;
    }
    let ids = sources(&blocks[i]);
    if !ls.iter().any(|r| {
        ids.contains(&r.source_index)
            && r.text.trim_matches(ucd::is_space) == ","
            && r.ink()[2] <= a[0]
            && (cy(r.ink()) - cy(a)).abs() <= 0.5 * h
    }) {
        return None;
    }
    let joined = geo::union_pair(b, a);
    if collision(joined, &[i, j], blocks, 0.01, true) {
        return None;
    }
    let new = before.replacen(
        ',',
        &format!(", {}", content(v).trim_matches(ucd::is_space)),
        1,
    ) + tail
        + after;
    let peer = blocks.remove(j);
    let index = i - usize::from(j < i);
    let owner = &mut blocks[index];
    owner["content"] = json!(new);
    owner["bbox"] = json!(geo::union_pair(bbox(owner), bbox(&peer)));
    owner["_tight_output_bbox"] = json!(joined);
    owner["_formula_members"]
        .as_array_mut()?
        .extend(members(&peer).map(Value::from));
    merge_glyphs(owner, &peer);
    Some(index)
}
/// 借助压缩前的左括号、分支来源与短尾，将独立条件精确插回分段式。
pub(super) fn conditions(
    ls: &[Item],
    blocks: &mut Vec<Value>,
    used: &mut Claimed,
    branches: &ink::Branches,
) {
    for l in ls {
        let Some((brace, term, tail)) = branches.get(&l.source_index) else {
            continue;
        };
        if used.contains(&l.source_index) || tail.is_empty() {
            continue;
        }
        for i in 0..blocks.len() {
            let v = &blocks[i];
            if !members(v).any(|id| id == *brace)
                || !members(v).any(|id| id == *term)
                || content(v).matches(tail.as_str()).count() != 1
            {
                continue;
            }
            let b = geo::union_pair(output(v), l.ink());
            let i = if collision(b, &[i], blocks, 0.01, true) {
                let Some(owner) = branch(i, l, tail, blocks, ls, b) else {
                    continue;
                };
                owner
            } else {
                i
            };
            let v = &mut blocks[i];
            let Some((before, after)) = content(v).split_once(tail.as_str()) else {
                continue;
            };
            let sep = if !after.is_empty()
                && !after.starts_with(ucd::is_space)
                && !after.starts_with("\\tag{")
            {
                "\n"
            } else {
                ""
            };
            v["content"] = json!(format!(
                "{before}{tail} {}{sep}{after}",
                l.text.trim_matches(ucd::is_space)
            ));
            v["bbox"] = json!(geo::union_pair(bbox(v), l.bbox));
            if v.get("_tight_output_bbox").is_some() {
                v["_tight_output_bbox"] = json!(geo::union_pair(output(v), l.ink()))
            }
            append(v, l);
            used.insert(l.source_index);
            break;
        }
    }
}
/// 紧贴数字且已位于短公式裁剪区的细小重音，只有唯一归属时才能重新纳入。
pub(super) fn accents(ls: &[Item], blocks: &mut [Value], used: &mut Claimed) {
    let digits = ls
        .iter()
        .filter(|l| re!(r"^\d+$").is_match(l.text.trim_matches(ucd::is_space)))
        .map(|l| (l.source_index, l.ink()))
        .collect::<HashMap<_, _>>();
    if digits.is_empty() {
        return;
    }
    for l in ls {
        let Some(a) = l.ink_bbox else { continue };
        let h = height(a);
        if used.contains(&l.source_index)
            || !l.paragraph_formula_context
            || l.angle != 0
            || h <= 0.
            || !(h < 0.25 * width(a) || height(l.bbox) >= 2. * h)
        {
            continue;
        }
        let mut owners = blocks.iter().enumerate().filter(|(_, v)| {
            let b = output(v);
            angle(v) == 0
                && v["_tight_output_bbox"].is_array()
                && members(v).count() > 1
                && width(a) <= 1.5 * height(b)
                && geo::overlap(a, b, false) >= 0.8
                && members(v).filter_map(|i| digits.get(&i)).any(|&d| {
                    geo::axis_overlap(a, d, 0, true) >= 0.7
                        && distance(a, d) <= 0.4 * height(d)
                        && height(b) <= 3. * height(d)
                })
        });
        let (Some((i, v)), None) = (owners.next(), owners.next()) else {
            continue;
        };
        let b = geo::union_pair(a, output(v));
        if collision(b, &[i], blocks, 0.01, true) {
            continue;
        }
        let v = &mut blocks[i];
        v["bbox"] = json!(geo::union_pair(bbox(v), l.bbox));
        v["_tight_output_bbox"] = json!(b);
        v["content"] = json!(join(content(v), &l.text, false));
        append(v, l);
        used.insert(l.source_index);
    }
}
/// 同起点且来源连续无交集的嵌套碎片按原始文字合并，禁止跨正文或重复消费。
pub(super) fn coincident(ls: &[Item], blocks: &mut Vec<Value>, size: Size) -> Result<()> {
    let ids = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            (angle(v) == 0
                && members(v).count() >= 3
                && !content(v).contains("\\tag{")
                && v["_tight_output_bbox"].is_array())
            .then_some(i)
        })
        .collect::<Vec<_>>();
    let mut used = BTreeSet::new();
    let mut remove = BTreeSet::new();
    for (pos, &i) in ids.iter().enumerate() {
        for &j in &ids[pos + 1..] {
            if used.contains(&i) || used.contains(&j) {
                continue;
            }
            let (inner, outer) = if geo::area(output(&blocks[i])) <= geo::area(output(&blocks[j])) {
                (i, j)
            } else {
                (j, i)
            };
            let (a, b) = (output(&blocks[inner]), output(&blocks[outer]));
            if (a[0] - b[0]).abs().max((a[1] - b[1]).abs()) > 1.
                || a[2] + 1. >= b[2]
                || a[3] + 1. >= b[3]
            {
                continue;
            }
            let (mut left, right) = (sources(&blocks[inner]), sources(&blocks[outer]));
            if !left.is_disjoint(&right) {
                continue;
            }
            left.extend(right);
            if left.first().unwrap().abs_diff(*left.last().unwrap()) != left.len() as u64 - 1 {
                continue;
            }
            let ms = ls
                .iter()
                .filter(|l| left.contains(&l.source_index))
                .map(|l| (l, l.ink()))
                .collect::<Vec<_>>();
            if ms.len() != left.len() || ms.iter().any(|(l, _)| roles::prose(&l.text, 3)) {
                continue;
            }
            if let Some(v) = block(&ms, size, 0, -1, true)? {
                blocks[outer] = v;
                remove.insert(inner);
                used.extend([i, j])
            }
        }
    }
    for i in remove.into_iter().rev() {
        blocks.remove(i);
    }
    Ok(())
}
