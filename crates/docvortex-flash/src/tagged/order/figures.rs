//! 图题位置修复只移动双方唯一确认的图块，不能改变相邻正文顺序。
use super::*;

/// 识别需要保护的视觉组，正文图注不能成为自己的视觉父块。
pub(super) fn visual(v: &Value) -> bool {
    matches!(string(&v["type"]), "image" | "table" | "chart")
}
/// 图题候选可以来自普通正文或明确的 caption 标记。
fn caption(v: &Value) -> bool {
    matches!(string(&v["type"]), "text" | "caption" | "image_caption")
}
/// 检查标记图题在前而中间正文实际位于图题组合下方的冲突，返回图像是否在上。
fn inversion(blocks: &[Value], cap: usize, fig: usize) -> Option<bool> {
    let (p, q) = (rect(&blocks[fig]), rect(&blocks[cap]));
    let h = q[3] - q[1];
    if overlap_x(p, q) < 0.85 {
        return None;
    }
    let (above, t, b, floor, y, z) = if (0.0..=2.2 * h).contains(&(q[1] - p[3])) {
        (true, p[3], q[1], q[3], p[3] - h, q[3])
    } else if (0.0..=2.2 * h).contains(&(p[1] - q[3])) {
        (false, q[3], p[1], p[3], q[1], p[1] + h)
    } else {
        return None;
    };
    if !blocks[cap + 1..fig].iter().any(|v| {
        matches!(string(&v["type"]), "text" | "list")
            && rect(v)[1] >= floor
            && overlap_x(p, rect(v)) >= 0.35
    }) {
        return None;
    }
    for (j, v) in blocks.iter().enumerate() {
        let r = rect(v);
        if j == fig || overlap_x(r, q) < 0.25 {
            continue;
        }
        if j != cap && r[1] < b && r[3] > t {
            return None;
        }
        if !visual(v) {
            continue;
        }
        if r[1] < z && r[3] >= y {
            return None;
        }
        let gap = if above { r[1] - q[3] } else { q[1] - r[3] };
        if (0.0..=(b - t) * 1.5).contains(&gap) {
            return None;
        }
    }
    Some(above)
}
/// 在几何序列中再次核验每组冲突。只有图像可以出现在两个匹配成员之间。
pub(super) fn repair(blocks: &mut Blocks, roles: &Roles, size: Size) -> bool {
    if blocks.len() < 3
        || roles.is_empty()
        || !blocks
            .iter()
            .any(|b| b["type"] == "image" && truth(&b[KEY]))
        || blocks.iter().any(|b| !truth(&b["bbox"]))
    {
        return false;
    }
    let counts = counts(blocks);
    let owned = blocks.iter().map(parent).collect::<HashSet<_>>();
    let mut seen = vec![];
    let mut pairs = vec![];
    let mut degree = vec![0; blocks.len()];
    for (i, b) in blocks.iter().enumerate() {
        let id = node(b);
        if counts[id] != 1 || truth(&b["angle"]) {
            continue;
        }
        if caption(b)
            && roles.contains_key(id)
            && parent(b).is_empty()
            && captions::prefix(&plain(b)).is_some()
        {
            seen.push(i)
        } else if b["type"] == "image" && !id.is_empty() && !owned.contains(id) {
            for &j in &seen {
                if let Some(above) = inversion(blocks, j, i) {
                    pairs.push((i, j, above));
                    degree[i] += 1;
                    degree[j] += 1
                }
            }
        }
    }
    if pairs.is_empty() {
        return false;
    }
    let geometry = sort(blocks, size);
    let mut positions = vec![0; blocks.len()];
    for (j, &i) in geometry.iter().enumerate() {
        positions[i] = j
    }
    let mut moved = HashSet::new();
    let mut matched = HashMap::new();
    for (i, j, above) in pairs {
        if degree[i] != 1 || degree[j] != 1 {
            continue;
        }
        let (a, b) = if above {
            (positions[i], positions[j])
        } else {
            (positions[j], positions[i])
        };
        if a < b
            && geometry[a + 1..b]
                .iter()
                .all(|&k| blocks[k]["type"] == "image")
        {
            moved.insert(i);
            matched.insert(j, (i, above));
        }
    }
    if matched.is_empty() {
        return false;
    }
    let mut order = Vec::with_capacity(blocks.len());
    let mut anchors = vec![];
    for i in 0..blocks.len() {
        if moved.contains(&i) {
            continue;
        }
        if let Some(&(j, above)) = matched.get(&i) {
            let n = order.len();
            if above {
                order.extend([j, i]);
                anchors.push((n, n + 1))
            } else {
                order.extend([i, j]);
                anchors.push((n + 1, n))
            }
        } else {
            order.push(i)
        }
    }
    reorder(blocks, &order);
    captions::reordered(blocks, &anchors, roles);
    true
}
/// 作者标记中紧跟图表的编号标题实际位于上方时，仅交换这一对的位置。
pub(super) fn swap(blocks: &mut [Value], size: Size) -> bool {
    static TABLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\s*(?:tab(?:le)?\.?\s*|表\s*)\d+(?:(?:\s*\.\s*|[-–])\d+)*(?:[.．:：]\s+|\s*[:：]\s*)").unwrap()
    });
    if blocks.len() < 2
        || blocks.iter().any(|v| !truth(&v["bbox"]))
        || !blocks.iter().any(|v| visual(v) && truth(&v[KEY]))
    {
        return false;
    }
    let adjacent = sort(blocks, size)
        .windows(2)
        .map(|p| (p[0], p[1]))
        .collect::<HashSet<_>>();
    let count = counts(blocks);
    let mut pairs = vec![];
    for (i, pair) in blocks.windows(2).enumerate() {
        let (v, c) = (&pair[0], &pair[1]);
        let j = i + 1;
        if !visual(v)
            || truth(&v["angle"])
            || truth(&c["angle"])
            || [v, c]
                .iter()
                .any(|b| node(b).is_empty() || count[node(b)] != 1)
        {
            continue;
        }
        let linked = parent(c) == node(v);
        if !parent(c).is_empty() && !linked {
            continue;
        }
        if v["type"] == "table" {
            if !matches!(string(&c["type"]), "text" | "caption" | "table_caption")
                || !TABLE.is_match(&plain(c))
            {
                continue;
            }
        } else if !caption(c) || captions::prefix(&plain(c)).is_none() {
            continue;
        }
        let (p, q) = (rect(v), rect(c));
        let gap = p[1] - q[3];
        if gap < 0.
            || gap > (2.2 * (q[3] - q[1])).max(0.03)
            || overlap_x(p, q) < 0.7
            || !(adjacent.contains(&(j, i)) || linked && adjacent.contains(&(i, j)))
        {
            continue;
        }
        if blocks.iter().enumerate().any(|(k, b)| {
            let r = rect(b);
            k != i
                && overlap_x(r, q) >= 0.25
                && (k != j && r[1] < p[1] && r[3] > q[3]
                    || !linked
                        && visual(b)
                        && (0.0..=(1.5 * gap).max(0.005)).contains(&(q[1] - r[3])))
        }) {
            continue;
        }
        pairs.push((i, j))
    }
    for &(i, j) in &pairs {
        blocks.swap(i, j)
    }
    !pairs.is_empty()
}
