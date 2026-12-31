//! 标记文档阅读顺序。可信节点优先，仅在局部证据或严重回跳与几何顺序一致时修复。
use super::*;
use docvortex_common::xycut;
use docvortex_core::median;

type Entry = (Box4, Vec<usize>);
/// 将几何分组的排序结果展开回原块位置。组内保留原标记顺序。
fn sort_entries(entries: Vec<Entry>, options: xycut::Config, out: &mut Vec<usize>) {
    let boxes = entries.iter().map(|v| Some(v.0)).collect::<Vec<_>>();
    for i in xycut::order(&boxes, options) {
        out.extend(&entries[i].1)
    }
}
/// 页眉页脚独立排序，正文按父图及其图题组成的联合框进行 XY-Cut 划分。
pub(crate) fn sort(blocks: &[Value], size: Size) -> Vec<usize> {
    let (mut head, mut tail, mut body, mut invalid) = (vec![], vec![], vec![], vec![]);
    let mut owners = HashMap::new();
    for (i, v) in blocks.iter().enumerate() {
        let Some(b) = bbox(&v["bbox"]) else {
            invalid.push(i);
            continue;
        };
        if parent(v).is_empty() {
            let kind = string(&v["type"]);
            if kind == "header" || kind == "page_number" && b[3] < 0.12 {
                head.push((points(b, size), vec![i]));
                continue;
            }
            if kind == "footer" || kind == "page_number" && b[3] >= 0.12 {
                tail.push((points(b, size), vec![i]));
                continue;
            }
        }
        body.push(i);
        if !node(v).is_empty() {
            owners
                .entry(node(v))
                .and_modify(|o| *o = None)
                .or_insert(Some(i));
        }
    }
    let mut children = HashSet::new();
    let mut groups = HashMap::new();
    for &i in &body {
        if let Some(&Some(j)) = owners.get(parent(&blocks[i]))
            && i != j
        {
            groups.entry(j).or_insert_with(|| vec![j]).push(i);
            children.insert(i);
        }
    }
    let (mut entries, mut widths, mut words) = (vec![], vec![], vec![]);
    for i in body {
        if children.contains(&i) {
            continue;
        }
        let mut group = groups.remove(&i).unwrap_or_else(|| vec![i]);
        group.sort_unstable();
        let b = group
            .iter()
            .map(|&i| points(rect(&blocks[i]), size))
            .reduce(geo::union_pair)
            .unwrap();
        let w = b[2] - b[0];
        if w > 0. {
            widths.push(w);
            if group.len() == 1
                && matches!(string(&blocks[i]["type"]), "text" | "list")
                && !truth(&blocks[i]["angle"])
            {
                words.push(w)
            }
        }
        entries.push((b, group))
    }
    let root_median_width = (words.len() >= 3).then(|| {
        let text = median(words);
        let all = median(widths);
        if all < 0.5 * size[0] {
            text.max(all)
        } else {
            text
        }
    });
    let mut out = Vec::with_capacity(blocks.len());
    sort_entries(head, xycut::Config::default(), &mut out);
    sort_entries(
        entries,
        xycut::Config {
            root_median_width,
            min_vertical_gap: 1.,
            ..Default::default()
        },
        &mut out,
    );
    sort_entries(tail, xycut::Config::default(), &mut out);
    out.extend(invalid);
    out
}
/// 在可信块的几何名次中求最长递增子序列，以其作为插入剩余正文的稳定锚点。
fn anchors(ranks: &[Option<usize>]) -> HashSet<usize> {
    let mut tails = Vec::<(usize, usize)>::new();
    let mut prev = vec![None; ranks.len()];
    for (i, &v) in ranks.iter().enumerate() {
        let Some(x) = v else { continue };
        let j = tails.partition_point(|&(n, _)| n < x);
        if j > 0 {
            prev[i] = Some(tails[j - 1].1)
        }
        if j == tails.len() {
            tails.push((x, i))
        } else {
            tails[j] = (x, i)
        }
    }
    let mut cursor = tails.last().map(|v| v.1);
    let mut ids = HashSet::new();
    while let Some(i) = cursor {
        ids.insert(i);
        cursor = prev[i]
    }
    ids
}
/// 可信内容的相对顺序不受孤立离群框影响，未定位的块排在尾部。
pub(crate) fn merge(trusted: Blocks, mut rest: Blocks, size: Size) -> Blocks {
    if trusted.is_empty() {
        return rest;
    }
    let mut all = vec![];
    for mut b in trusted {
        if b.as_object_mut()
            .and_then(|m| m.remove("_linked_raster_underlay"))
            .as_ref()
            .is_some_and(truth)
        {
            rest.push(b)
        } else {
            all.push(b)
        }
    }
    if rest.is_empty() {
        return all;
    }
    let n = all.len();
    all.extend(rest);
    let mut ranks = vec![None; all.len()];
    for (pos, i) in sort(&all, size).into_iter().enumerate() {
        if truth(&all[i]["bbox"]) {
            ranks[i] = Some(pos)
        }
    }
    let mut pending = (n..all.len())
        .filter(|&i| ranks[i].is_some())
        .collect::<Vec<_>>();
    pending.sort_by_key(|&i| ranks[i]);
    let mut pending = pending.into_iter().peekable();
    let anchors = anchors(&ranks[..n]);
    let mut out = Vec::with_capacity(all.len());
    for i in 0..n {
        if anchors.contains(&i) {
            while pending.peek().is_some_and(|&j| ranks[j] < ranks[i]) {
                out.push(all[pending.next().unwrap()].take())
            }
        }
        out.push(all[i].take())
    }
    out.extend(pending.map(|j| all[j].take()));
    out.extend(
        all.into_iter()
            .enumerate()
            .skip(n)
            .filter_map(|(i, b)| ranks[i].is_none().then_some(b)),
    );
    out
}
/// 置换保留完整的块属性，包括后续要合并的段落切片。
fn reorder(blocks: &mut Blocks, order: &[usize]) {
    *blocks = order.iter().map(|&i| blocks[i].take()).collect()
}

mod figures;
mod folio;
/// 只有段落、标题和列表参与严重逆序判定。
fn prose(v: &Value) -> bool {
    matches!(
        string(&v["type"]),
        "text" | "paragraph_title" | "doc_title" | "list"
    )
}
/// 跳过页边、脚注及大图内部说明，避免混入另一种阅读流。
fn body<'a>(iter: impl Iterator<Item = &'a Value> + Clone, trusted: bool) -> Vec<Box4> {
    static NOTE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\s*(?:\d{1,3}|[*†‡§])[\s.)]\s*\S").unwrap());
    let images = iter
        .clone()
        .filter(|v| v["type"] == "image")
        .map(rect)
        .filter(|b| b[2] - b[0] >= 0.15 && b[3] - b[1] >= 0.1 && geo::area(*b) < 0.8)
        .collect::<Vec<_>>();
    iter.filter_map(|v| {
        if trusted && !truth(&v[KEY]) || !prose(v) || truth(&v["angle"]) {
            return None;
        }
        let b = bbox(&v["bbox"])?;
        if b[1] <= 0.05
            || b[3] <= 0.1
            || b[3] >= 0.92
            || b[1] >= 0.78 && v["type"] == "text" && NOTE.is_match(&plain(v))
        {
            return None;
        }
        if v["type"] != "list"
            && !plain(v)
                .chars()
                .any(|c| ucd::is_alpha(c) || ucd::is_numeric(c))
        {
            return None;
        }
        if v["type"] == "text" && images.iter().any(|&p| geo::overlap(b, p, true) >= 0.5) {
            return None;
        }
        Some(b)
    })
    .collect()
}
/// 同一栏在后续正文回跳超过页高的指定比例。
fn vertical(boxes: &[Box4]) -> bool {
    boxes.iter().enumerate().any(|(i, &a)| {
        boxes[i + 1..]
            .iter()
            .any(|&b| a[1] - b[3] >= 0.15 && overlap_x(a, b) >= 0.7)
    })
}
/// 检查左右栏穿插后又回到原栏的顺序冲突。原排列的左栏还需有足够水平重叠。
fn reentry(boxes: &[Box4], same: bool) -> bool {
    for pivot in 1..boxes.len().saturating_sub(1) {
        let b = boxes[pivot];
        let mut left = vec![];
        let mut right = false;
        for &a in &boxes[..pivot] {
            if geo::axis_overlap(a, b, 1, true) < 0.3 {
                continue;
            }
            if a[2] + 0.02 < b[0] {
                left.push(a)
            } else if b[2] + 0.02 < a[0] {
                right = true
            }
        }
        if left.is_empty() && !right {
            continue;
        }
        for &c in &boxes[pivot + 1..] {
            if geo::axis_overlap(b, c, 1, true) < 0.3 {
                continue;
            }
            if !left.is_empty()
                && c[2] + 0.02 < b[0]
                && (!same || left.iter().any(|&a| overlap_x(a, c) >= 0.5))
                || right && b[2] + 0.02 < c[0]
            {
                return true;
            }
        }
    }
    false
}
/// 非 PDF/UA 结构只有在可信正文无重叠且几何重排完全消除冲突时才可重排。
fn severe(blocks: &mut Blocks, size: Size) -> Option<&'static str> {
    let trusted = blocks
        .iter()
        .filter(|v| truth(&v[KEY]) && truth(&v["bbox"]) && !truth(&v["angle"]))
        .collect::<Vec<_>>();
    if trusted.len() < 3 {
        return None;
    }
    let boxes = trusted
        .into_iter()
        .filter(|v| prose(v))
        .map(rect)
        .collect::<Vec<_>>();
    if boxes.iter().enumerate().any(|(i, &a)| {
        boxes[i + 1..]
            .iter()
            .any(|&b| geo::overlap(a, b, true) >= 0.05)
    }) {
        return None;
    }
    let current = body(blocks.iter(), true);
    let backwards = vertical(&current);
    if !backwards && !reentry(&current, true) {
        return None;
    }
    let order = sort(blocks, size);
    if order.iter().copied().eq(0..blocks.len()) {
        return None;
    }
    let alternative = body(order.iter().map(|&i| &blocks[i]), false);
    if vertical(&alternative) || reentry(&alternative, false) {
        return None;
    }
    reorder(blocks, &order);
    Some(if backwards {
        "severe_non_ua_vertical_fallback"
    } else {
        "severe_non_ua_reentry_fallback"
    })
}
/// 先处理唯一图题关系，再验证相邻页码，最后检查明显违反版面的正文或上置标题。
pub(crate) fn prefer(
    pages: &mut [Blocks],
    marked: &[(usize, Size)],
    roles: &Roles,
    doc: Option<&PdfDocument>,
    ua: bool,
) -> Vec<Value> {
    let positions = marked
        .iter()
        .enumerate()
        .map(|(i, v)| (v.0, i))
        .collect::<HashMap<_, _>>();
    let mut repairs = vec![];
    for (i, &(page, size)) in marked.iter().enumerate() {
        let mut record = |action: &str| repairs.push(json!({"page_idx":page,"action":action}));
        let mut blocks = std::mem::take(&mut pages[i]);
        let near = folio::Neighbors::new(pages, &positions, doc, page);
        if figures::repair(&mut blocks, roles, size) {
            record("figure_inversion");
            if let Some(action) = near.normalize(&mut blocks) {
                record(action)
            }
        } else if near.blocked(&mut blocks, size) {
            record("folio_blocked_body")
        } else {
            if let Some(action) = near.normalize(&mut blocks) {
                record(action)
            }
            if !ua && let Some(action) = severe(&mut blocks, size) {
                record(action)
            }
            if figures::swap(&mut blocks, size) {
                record("above_caption_swap")
            }
        }
        pages[i] = blocks
    }
    repairs
}
