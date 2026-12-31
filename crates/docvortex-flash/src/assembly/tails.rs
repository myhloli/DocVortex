//! 列表引导文字与未收句的跨块续行。
use super::{merge::*, *};
/// 仅取有可定位行框的普通正文。
fn text_ids(blocks: &[Assembled]) -> Vec<usize> {
    blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (b.kind() == "text" && b.count() > 0).then_some(i))
        .collect()
}
/// 列表第一项紧邻唯一同字体短引导语时，将后者写回原位。
fn first_intro(mut blocks: Vec<Assembled>) -> Vec<Assembled> {
    let mut removed = BTreeSet::new();
    let mut changed = BTreeSet::new();
    for i in 0..blocks.len() {
        let p = &blocks[i];
        if changed.contains(&i)
            || p.kind() != "text"
            || p.count() == 0
            || p.flag("_protected_hard_break_before")
            || !re!(r"^\s*[（(]1[）)]\s").is_match(p.text())
        {
            continue;
        }
        let b = p.first();
        let h = p.em(depth(b));
        let mut candidates = blocks.iter().enumerate().filter(|&(j, q)| {
            i != j
                && !removed.contains(&j)
                && q.kind() == "text"
                && q.count() == 1
                && (0.0..=0.5 * h).contains(&(b[1] - q.bbox()[3]))
                && (b[0] - q.bbox()[0]).abs() < 0.3 * h
                && p.value["_font_signatures"] == q.value["_font_signatures"]
        });
        if let Some((j, _)) = candidates.next()
            && candidates.next().is_none()
        {
            blocks[j] = group(&blocks, &[j, i], false);
            changed.insert(j);
            removed.insert(i);
        }
    }
    if removed.is_empty() {
        return blocks;
    }
    blocks
        .into_iter()
        .enumerate()
        .filter_map(|(i, v)| (!removed.contains(&i)).then_some(v))
        .collect()
}
/// 遇到列表硬边界时，只沿同栏回溯最多三个引导语组件。
pub(super) fn introductions(input: Vec<Assembled>) -> Vec<Assembled> {
    let blocks = first_intro(input);
    let ids = text_ids(&blocks);
    let mut changes = Merges::default();
    let cmp = |&i: &usize, &j: &usize| blocks[i].key().partial_cmp(&blocks[j].key()).unwrap();
    for &i in &ids {
        let p = &blocks[i];
        if !p.flag("_hard_break_before") || !pattern!(LIST).is_match(p.text()) {
            continue;
        }
        let preceding = ids
            .iter()
            .rev()
            .copied()
            .filter(|&j| !changes.used.contains(&j) && blocks[j].key() < p.key());
        let Some(first) = preceding.clone().max_by(cmp) else {
            continue;
        };
        let b = &blocks[first];
        let h = b.em(depth(b.last()));
        let Some([x, y]) = b.interval() else { continue };
        if width(b.last()) > 0.35 * (y - x)
            || !b.text().trim_end().ends_with([':', '：'])
            || !b.same_lane(p, h)
        {
            continue;
        }
        let mut indices = vec![first];
        let mut cursor = b;
        while indices.len() < 3 {
            let Some(j) = preceding
                .clone()
                .filter(|&j| {
                    !indices.contains(&j)
                        && blocks[j].key() < cursor.key()
                        && blocks[j].same_lane(cursor, h)
                })
                .max_by(cmp)
            else {
                break;
            };
            let prev = &blocks[j];
            let local = prev.pair_height(cursor).unwrap_or(h);
            if prev.flag("_hard_break_before")
                || !prev.same_lane(cursor, local)
                || (cursor.first()[1] - prev.last()[3]).abs() > local
            {
                break;
            }
            indices.push(j);
            cursor = prev;
        }
        if indices.len() > 1 {
            changes.insert(&indices, group(&blocks, &indices, false));
        }
    }
    changes.finish(blocks)
}
/// 局部栏误判时，仅借助对齐、字体、句首小写和近满行证据重新估计正文宽度。
fn actual_width(p: &Assembled, q: &Assembled, h: f64) -> Option<f64> {
    let ([x, y], [u, v]) = (p.interval()?, q.interval()?);
    if u > x - 3. * h
        || (v - y).abs() > 0.75 * h
        || p.count() < 2
        || !q
            .text()
            .trim_start()
            .chars()
            .next()
            .is_some_and(ucd::is_lower)
    {
        return None;
    }
    let (a, b) = (p.last(), q.first());
    let measured = width(union(p.local_rows())?);
    ((0.0..=0.5 * h).contains(&(b[1] - a[3]))
        && (b[0] - a[0]).abs() <= 0.25 * h
        && ((b[2] - a[2]).abs() <= 0.25 * h || q.count() == 1 && width(b) >= 0.5 * width(a))
        && width(a) >= 0.85 * measured
        && !p.array("_font_signatures").is_empty()
        && p.value["_font_signatures"] == q.value["_font_signatures"])
        .then_some(measured)
}
/// 确认正文的栏角色、首尾占宽和间距，并拒绝受保护分隔及中途穿过的其他文字块。
fn continuation(blocks: &[Assembled], i: usize, j: usize) -> bool {
    let (p, q) = (&blocks[i], &blocks[j]);
    let (a, b) = (p.last(), q.first());
    let h = p.pair_height(q).unwrap_or((depth(a) + depth(b)) * 0.5);
    let span_height = h.max((depth(a).max(0.1) + depth(b).max(0.1)) * 0.5);
    let span = p.flag("_lane_is_span")
        && q.flag("_lane_is_span")
        && p.direction() == q.direction()
        && p.declared()
            .zip(q.declared())
            .is_some_and(|([x, y], [u, v])| {
                (x - u).abs() <= 0.75 * span_height && (y - v).abs() <= 0.75 * span_height
            });
    let hard = q.flag("_hard_break_before");
    let numbered = q.count() == 1
        && !hard
        && pattern!(LIST).is_match(q.text())
        && p.text().trim_end().ends_with([':', '：']);
    let url = re!(r"(?i)^\s*(?:https?://|www\.)").is_match(q.text());
    let aligned = p.count() >= 2 && q.count() == 1 && (b[0] - a[0]).abs() <= 0.75 * h;
    let narrow = numbered || url || aligned;
    let label = !url
        && re!(r"^\s*[A-Za-z\u3400-\u9fff]{1,12}\s*[:：]").is_match(q.text())
        && (if span { q.declared() } else { q.interval() })
            .is_some_and(|[x, y]| width(b) >= 0.5 * (y - x));
    if q.flag("_protected_hard_break_before")
        || hard && (span || !narrow)
        || q.flag("_leading_emphasis_start")
        || label && (span || !aligned)
        || !p.value["_hanging_indent_group"].is_null()
        || !q.value["_hanging_indent_group"].is_null()
        || pattern!(CAPTION).is_match(p.text())
        || !span && !numbered && !url && prose::terminal(p.text())
    {
        return false;
    }
    let w = if span {
        let [x, y] = p.declared().unwrap();
        y - x
    } else if let Some(width) = actual_width(p, q, h) {
        width
    } else if let Some([x, y]) = p.interval()
        && p.same_lane(q, h)
    {
        y - x
    } else {
        return false;
    };
    let h = if span { span_height } else { h };
    let min_a = if span {
        0.8
    } else if numbered {
        0.5
    } else {
        0.65
    };
    let min_b = if span { 0.8 } else { 0.65 };
    let reference = if narrow {
        p.local_rows().map(width).fold(f64::NEG_INFINITY, f64::max)
    } else {
        width(a)
    };
    reference >= min_a * w
        && (!span && narrow || width(b) >= min_b * w)
        && (-h..=1.5 * h).contains(&(b[1] - a[3]))
        && !p.font_conflict(q)
        && !skips(blocks, i, j, h)
}
/// 每次只能合并最靠前的可连接行对，并使用合并后的新行框重新判断后续段尾。
pub(super) fn unterminated(mut blocks: Vec<Assembled>) -> Vec<Assembled> {
    loop {
        let mut ids = text_ids(&blocks);
        ids.sort_by(|&i, &j| blocks[i].key().partial_cmp(&blocks[j].key()).unwrap());
        let next = ids.iter().enumerate().find_map(|(k, &i)| {
            let a = blocks[i].last();
            let &j = ids[k + 1..]
                .iter()
                .find(|&&j| geo::axis_overlap(a, blocks[j].first(), 0, true) >= 0.5)?;
            continuation(&blocks, i, j).then_some((i, j))
        });
        let Some((i, j)) = next else { return blocks };
        blocks[i] = group(&blocks, &[i, j], false);
        blocks.remove(j);
    }
}
