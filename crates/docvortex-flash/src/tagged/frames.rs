//! 对标记为同级插图的屏幕和边框，根据绘制顺序、包含关系及边框的实际透明窗口决定是否拼合。
use super::*;
use docvortex_pdf::objects::{read_frame_opening, screen_fits_opening};

/// 从图块读取属于原件的绘制对象编号。
pub(super) fn members(v: &Value) -> impl Iterator<Item = usize> + '_ {
    array(&v[KEY]["members"])
        .iter()
        .filter_map(|v| v.as_u64().map(|i| i as usize))
}
/// 在同一父结构中选取独立绘制的外框和较早出现的内屏，排除第三幅视觉内容。
fn pairs(p: &MarkedPage, blocks: &[Value], parents: &Roles) -> Vec<(usize, usize, usize)> {
    let attached = blocks
        .iter()
        .map(parent)
        .filter(|v| !v.is_empty())
        .collect::<HashSet<_>>();
    let mut groups = HashMap::<&str, Vec<(Box4, usize, Vec<usize>)>>::new();
    for (i, b) in blocks.iter().enumerate() {
        let id = node(b);
        let Some(group) = parents.get(id) else {
            continue;
        };
        if b["type"] != "image" || attached.contains(id) || truth(&b[KEY]["link_target"]) {
            continue;
        }
        let ids = members(b).collect::<Vec<_>>();
        if ids
            .iter()
            .any(|&k| p.objects.get(k).is_some_and(|o| o.kind == 3))
        {
            groups.entry(group).or_default().push((rect(b), i, ids));
        }
    }
    let mut out = vec![];
    for list in groups.values_mut() {
        list.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.1.cmp(&b.1))
        });
        for (outer, i, m) in list.iter() {
            let [index] = m.as_slice() else { continue };
            let area = geo::area(*outer);
            if !p.objects[*index].occurrence.is_empty() || area <= 0. {
                continue;
            }
            let start = list.partition_point(|v| v.0[0] < outer[0] - 0.0005);
            for (inner, j, subject) in &list[start..] {
                if inner[0] >= outer[2] {
                    break;
                }
                if subject.iter().any(|k| k >= index)
                    || !(0.3..0.99).contains(&(geo::area(*inner) / area))
                    || geo::overlap(*inner, *outer, false) < 0.997
                {
                    continue;
                }
                if blocks.iter().enumerate().any(|(k, b)| {
                    k != *i
                        && k != *j
                        && matches!(string(&b["type"]), "image" | "chart" | "table" | "equation")
                        && geo::overlap(*inner, rect(b), true) >= 0.9
                }) {
                    continue;
                }
                out.push((*i, *j, *index))
            }
        }
    }
    out
}
/// 以零层图像的原始顺序匹配 PDFium 句柄，每个外框只读取一次透明区域，歧义配对全部放弃。
pub(super) fn join(
    doc: &PdfDocument,
    p: &MarkedPage,
    blocks: &mut Blocks,
    parents: &Roles,
) -> Result<()> {
    let all = pairs(p, blocks, parents);
    if all.is_empty() {
        return Ok(());
    }
    let page = doc.page(p.page_index).map_err(|e| invalid(e.to_string()))?;
    if page.rotation() != 0 {
        return Ok(());
    }
    let ids = p
        .objects
        .iter()
        .filter(|o| o.occurrence.is_empty() && o.kind == 3)
        .map(|o| o.index)
        .collect::<Vec<_>>();
    let images = page.image_nodes(15).map_err(|e| invalid(e.to_string()))?;
    let members_by_index = ids
        .iter()
        .copied()
        .zip(images.iter().filter(|v| v.depth == 0))
        .collect::<HashMap<_, _>>();
    if ids.len() != images.iter().filter(|v| v.depth == 0).count() {
        return Ok(());
    }
    let mut choices = vec![];
    let mut degrees = vec![0usize; blocks.len()];
    let mut cache = HashMap::new();
    for (i, j, k) in all {
        let Some(opening) = *cache.entry(k).or_insert_with(|| {
            read_frame_opening(members_by_index.get(&k)?, p.objects[k].bbox?, page.geometry)
        }) else {
            continue;
        };
        let inner = points(rect(&blocks[j]), p.size);
        let ids = members(&blocks[j]).collect::<Vec<_>>();
        if screen_fits_opening(opening, inner)
            || ids.len() > 1
                && ids
                    .iter()
                    .filter_map(|&x| p.objects.get(x))
                    .filter(|o| o.kind == 3)
                    .filter_map(|o| o.bbox)
                    .any(|b| {
                        geo::area(b) >= 0.9 * geo::area(inner) && screen_fits_opening(opening, b)
                    })
        {
            choices.push((i, j));
            degrees[i] += 1;
            degrees[j] += 1
        }
    }
    let mut removed = HashSet::new();
    for (i, j) in choices {
        if degrees[i] != 1 || degrees[j] != 1 {
            continue;
        }
        let mut ids = members(&blocks[i])
            .chain(members(&blocks[j]))
            .collect::<Vec<_>>();
        ids.sort_unstable();
        let mut frame = blocks[i].take();
        frame[KEY]["members"] = json!(ids);
        frame[KEY]["component_node_id"] = blocks[j][KEY]["node_id"].take();
        blocks[i.min(j)] = frame;
        removed.insert(i.max(j));
    }
    if !removed.is_empty() {
        *blocks = std::mem::take(blocks)
            .into_iter()
            .enumerate()
            .filter_map(|(i, b)| (!removed.contains(&i)).then_some(b))
            .collect()
    }
    Ok(())
}
