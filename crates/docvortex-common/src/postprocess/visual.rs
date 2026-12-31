//! 按可见相邻关系、原生父框和阅读顺序分配视觉标题及脚注。
use super::{captions::*, raw::*};
use crate::geometry::{bbox_center_distance, bbox_distance, intersection, nonempty, union};
use docvortex_schema::{BBox, VISUAL_MAIN_TYPES, VISUAL_TYPE_MAPPING};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// 将主体类型映射回最终双层块类别。
pub(super) fn visual_type(b: &Value) -> Option<&'static str> {
    VISUAL_MAIN_TYPES
        .iter()
        .find_map(|(k, v)| (kind(b) == k.as_str()).then_some(v.as_str()))
}
/// 读取题注和脚注的主体限制及角色，通用标注不限制主体。
pub(super) fn child_role(k: &str) -> Option<(Option<&'static str>, &'static str)> {
    match k {
        "caption" => Some((None, "caption")),
        "footnote" => Some((None, "footnote")),
        _ => VISUAL_TYPE_MAPPING
            .iter()
            .find_map(|(group, [_, caption, footnote])| {
                let role = if caption.as_str() == k {
                    "caption"
                } else if footnote.as_str() == k {
                    "footnote"
                } else {
                    return None;
                };
                Some((Some(group.as_str()), role))
            }),
    }
}
/// 对关系判定只取子块功能。
fn role(b: &Value) -> Option<&'static str> {
    child_role(kind(b)).map(|(_, role)| role)
}
/// 判断中间块是否既不与两端相交也不穿入垂直间隙。
pub(super) fn outside_gap(b: &Value, child: &Value, main: &Value) -> bool {
    let (x, a, m) = (bbox(b), bbox(child), bbox(main));
    let (top, bottom) = if a[3] <= m[1] {
        (a[3], m[1])
    } else if m[3] <= a[1] {
        (m[3], a[1])
    } else {
        return false;
    };
    let x = scale_bbox(x);
    ![a, m]
        .iter()
        .any(|&v| nonempty(intersection(x, scale_bbox(v))))
        && !(x[1] < bottom && x[3] > top)
}
/// 跳过同角色的相邻片段，若有真正的间隔障碍则排除此候选。
fn neighbor_distance(
    blocks: &[&Value],
    child: usize,
    main: usize,
    positioned: bool,
) -> Option<usize> {
    let c = blocks[child];
    let m = blocks[main];
    let role_c = role(c);
    if role_c == Some("footnote") && index(c) < index(m) {
        return None;
    }
    let mut dist = 1;
    for &between in &blocks[child.min(main) + 1..child.max(main)] {
        let other = role(between);
        if role_c == other {
            continue;
        }
        if other != Some("caption") && !(positioned && outside_gap(between, c, m)) {
            return None;
        }
        dist += 1;
    }
    Some(dist)
}
/// 沿表格串检查末端的题注方向，非表格主体只允许接显式表题。
fn chain_end(blocks: &[&Value], mut pos: usize, step: isize) -> bool {
    loop {
        let mut cursor = pos.checked_add_signed(step);
        let mut last = None;
        while let Some(i) = cursor.filter(|&i| i < blocks.len()) {
            if !matches!(
                child_role(kind(blocks[i])),
                Some((None | Some("table"), "caption"))
            ) {
                break;
            }
            last = Some(i);
            cursor = i.checked_add_signed(step);
        }
        let Some(last) = last else { return false };
        let Some(i) = cursor.filter(|&i| i < blocks.len()) else {
            return true;
        };
        match visual_type(blocks[i]) {
            Some("table") => pos = i,
            Some(_) if step < 0 => return kind(blocks[last]) == "table_caption",
            _ => return true,
        }
    }
}
/// 两段表题合并要求下一段不是新表号，且中心次序与间距合理。
fn same_cluster(upper: &Value, lower: &Value) -> bool {
    if table_prefix(&text(lower)) {
        return false;
    }
    let (a, b) = (bbox(upper), bbox(lower));
    same_line(a, b)
        || (a[1] + a[3] < b[1] + b[3]
            && (-overlap(height(a))..=gap(height(a).max(height(b)))).contains(&(b[1] - a[3])))
}
/// 在候选表格间双向扩展同一题注，逐步收窄可共同依附的表格集合。
fn cluster_bbox(blocks: &[&Value], child: usize, mains: &[usize]) -> BBox {
    let mut area = bbox(blocks[child]);
    let mut shared: Vec<_> = mains
        .iter()
        .copied()
        .filter(|&i| near(blocks[child], blocks[i]))
        .collect();
    if shared.is_empty() {
        return area;
    }
    for step in [-1isize, 1] {
        let mut pos = child;
        while let Some(j) = pos
            .checked_add_signed(step)
            .filter(|&j| j > mains[0] && j < mains[mains.len() - 1])
        {
            if role(blocks[j]) != Some("caption")
                || !same_cluster(blocks[pos.min(j)], blocks[pos.max(j)])
            {
                break;
            }
            let next: Vec<_> = shared
                .iter()
                .copied()
                .filter(|&i| near(blocks[j], blocks[i]))
                .collect();
            if next.is_empty() {
                break;
            }
            area = union(&[area, bbox(blocks[j])]).unwrap_or(area);
            shared = next;
            pos = j;
        }
    }
    area
}
/// 在有效邻居中先检查唯一原生父框，再按顺序、边缘或中心距离稳定消歧。
pub(super) fn best_parent(
    blocks: &[&Value],
    child: usize,
    mains: &[usize],
    positioned: bool,
) -> Option<usize> {
    let c = blocks[child];
    let candidates: Vec<_> = mains
        .iter()
        .filter(|&&m| m != child)
        .filter_map(|&m| Some((m, neighbor_distance(blocks, child, m, positioned)?)))
        .collect();
    if positioned && let Some(target) = native_target(c) {
        let mut hits = candidates
            .iter()
            .filter(|&&(i, _)| matches_target(blocks[i], target));
        if let Some(&(i, _)) = hits.next()
            && hits.next().is_none()
        {
            return Some(i);
        }
    }
    let min_distance = candidates.iter().map(|&(_, d)| d).min()?;
    let mut nearest: Vec<_> = candidates
        .into_iter()
        .filter_map(|(m, d)| (d == min_distance).then_some(m))
        .collect();
    nearest.sort_unstable();
    let first = nearest[0];
    let last = *nearest.last()?;
    if first == last {
        return Some(first);
    }
    let between = role(c) == Some("caption")
        && nearest
            .iter()
            .all(|&i| visual_type(blocks[i]) == Some("table"));
    if !positioned {
        if between && (chain_end(blocks, first, -1) || !chain_end(blocks, last, 1)) {
            return Some(last);
        }
        return nearest
            .iter()
            .rev()
            .copied()
            .find(|&i| i < child)
            .or(Some(first));
    }
    let area = if between {
        cluster_bbox(blocks, child, &nearest)
    } else {
        bbox(c)
    };
    let mut best = f64::INFINITY;
    let mut worst = f64::NEG_INFINITY;
    let mut winner = first;
    for &i in &nearest {
        let d = bbox_distance(area, bbox(blocks[i]));
        worst = worst.max(d);
        if d < best {
            best = d;
            winner = i
        }
    }
    if worst - best > 2. {
        return Some(winner);
    }
    if between {
        return Some(last);
    }
    if role(c) == Some("footnote") {
        return Some(first);
    }
    nearest.into_iter().min_by(|&a, &b| {
        bbox_center_distance(area, bbox(blocks[a]))
            .total_cmp(&bbox_center_distance(area, bbox(blocks[b])))
    })
}

pub(super) type Groups = BTreeMap<&'static str, Vec<Value>>;

/// 主体数据按所有权移动，图片和表格载荷不复制。子块顺序保留原始索引。
fn make_group(mut body: Value, visual: &str, mut children: Vec<Value>) -> Value {
    let mut group = json!({"index":index(&body),"type":visual});
    if let Some(v) = body.get("bbox") {
        group["bbox"] = v.clone()
    }
    for key in ["sub_type", "guess_lang"] {
        if let Some(value) = remove(&mut body, key)
            && value.as_str().is_some_and(|s| !s.is_empty())
            && (key == "sub_type" || visual == "code")
        {
            group[key] = value
        }
    }
    if visual == "table"
        && let Some(v) = remove(&mut body, "cell_merge")
    {
        group["cell_merge"] = v
    }
    for child in &mut children {
        child["type"] = format!("{visual}_{}", role(child).unwrap()).into();
        remove(child, "lines");
    }
    children.insert(0, body);
    children.sort_by_key(index);
    group["content"] = Value::Array(children);
    group
}
/// 返回四类视觉组以及无法匹配的题注。已取走的块留空供调用方过滤。
pub(super) fn regroup(
    blocks: &mut [Value],
    positioned: bool,
    membership: Option<&super::lists::ListMembers>,
) -> (Groups, Vec<Value>) {
    let mut order: Vec<_> = (0..blocks.len())
        .filter(|&i| {
            let b = &blocks[i];
            !(positioned
                && kind(b) == "list"
                && membership.map_or_else(
                    || arr(&b["content"]).is_empty() && text(b).trim().is_empty(),
                    |owners| !owners.contains_key(&i),
                ))
        })
        .collect();
    order.sort_by_key(|&i| index(&blocks[i]));
    let sorted: Vec<_> = order.iter().map(|&i| &blocks[i]).collect();
    let mains: Vec<_> = sorted
        .iter()
        .enumerate()
        .filter_map(|(p, b)| visual_type(b).map(|_| p))
        .collect();
    let mut assignments = Vec::new();
    for (i, b) in sorted.iter().enumerate() {
        let Some((required, _)) = child_role(kind(b)) else {
            continue;
        };
        let relevant: Vec<_> = mains
            .iter()
            .copied()
            .filter(|&p| required.is_none() || visual_type(sorted[p]) == required)
            .collect();
        assignments.push((
            order[i],
            best_parent(&sorted, i, &relevant, positioned).map(|m| order[m]),
        ));
    }
    let mut children: Vec<Vec<Value>> = vec![vec![]; blocks.len()];
    let mut unmatched = Vec::new();
    for (i, parent) in assignments {
        if let Some(p) = parent {
            children[p].push(blocks[i].take())
        } else {
            unmatched.push(blocks[i].take())
        }
    }
    let mut groups: Groups = VISUAL_MAIN_TYPES
        .iter()
        .map(|(_, k)| (k.as_str(), vec![]))
        .collect();
    for pos in mains {
        let i = order[pos];
        let k = visual_type(&blocks[i]).unwrap();
        groups.get_mut(k).unwrap().push(make_group(
            blocks[i].take(),
            k,
            std::mem::take(&mut children[i]),
        ));
    }
    (groups, unmatched)
}
