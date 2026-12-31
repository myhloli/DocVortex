//! 保留正文栏、文前机构和代码编号的局部顺序，最后插入绘制阶段延迟的图层。
use super::*;
/// 仅重排指定槽位，保留页边和其他无关块原位。
fn reorder(order: &mut [usize], selected: Vec<usize>, key: impl Fn(usize) -> [f64; 3]) {
    let mut ids = selected.iter().map(|&n| order[n]).collect::<Vec<_>>();
    ids.sort_by(|&i, &j| key(i).partial_cmp(&key(j)).unwrap());
    for (n, i) in selected.into_iter().zip(ids) {
        order[n] = i
    }
}
/// 所有成员都能唯一定位到窄栏时才按栏排序，文献上方还须排除插图等障碍。
fn columns(bs: &[Assembled], order: &mut [usize], p: &Prepared, refs: bool) {
    let top = if refs {
        if !p.numbered {
            return;
        }
        let Some(y) = p.references.iter().map(|r| r[1]).reduce(f64::min) else {
            return;
        };
        y
    } else {
        if !bs.iter().any(|v| v.flag("_caption_graphic")) {
            return;
        }
        f64::INFINITY
    };
    let mut body = vec![];
    let mut selected = vec![];
    for (j, &i) in order.iter().enumerate() {
        let v = &bs[i];
        let b = v.bbox();
        if refs {
            if v.kind() != "text"
                || b[3] >= top
                || v.members.is_empty()
                || !v.value["_reference_group"].is_null()
                || width(b) < 3. * median(v.members.iter().map(|l| l.height(l.bbox)).collect())
            {
                continue;
            }
            body.push(i)
        } else if matches!(v.kind(), "header" | "footer" | "page_number" | "aside_text") {
            continue;
        } else if v.kind() == "text" && v.members.len() >= 2 {
            body.push(i)
        }
        selected.push(j)
    }
    if body.len() < if refs { 4 } else { 3 } {
        return;
    }
    if refs
        && order[selected[0]..=*selected.last().unwrap()]
            .iter()
            .any(|&i| {
                matches!(
                    bs[i].kind(),
                    "image" | "table" | "equation" | "paragraph_title"
                )
            })
    {
        return;
    }
    let layout = layout::evidence(body.iter().flat_map(|&i| &bs[i].members), p.size, 0, &[]);
    if layout.lanes.len() < 2 {
        return;
    }
    let mut keys = vec![[0.; 3]; bs.len()];
    for &j in &selected {
        let i = order[j];
        let b = bs[i].bbox();
        let Some(lane) = layout.corridor(b) else {
            return;
        };
        if lane == [0., layout.width] {
            return;
        }
        keys[i] = [lane[0], b[1], if refs { 0. } else { b[0] }];
    }
    reorder(order, selected, |i| keys[i]);
}
/// 仅移动来源行号与代码声明一致的独立数字标记，不按内容猜测同名编号的归属。
fn markers(bs: Vec<Assembled>) -> Vec<Assembled> {
    let wanted = bs
        .iter()
        .filter_map(|v| v.value["_code_external_marker"].as_i64())
        .collect::<HashSet<_>>();
    if wanted.is_empty() {
        return bs;
    }
    let ids = bs
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            let [l] = v.members.as_slice() else {
                return None;
            };
            (wanted.contains(&l.source_index) && re!(r"^[0-9]{1,3}[.)]$").is_match(v.text()))
                .then_some((l.source_index, i))
        })
        .collect::<HashMap<_, _>>();
    let mut slots = bs.into_iter().map(Some).collect::<Vec<_>>();
    let mut markers = ids
        .into_iter()
        .map(|(key, i)| (key, slots[i].take().unwrap()))
        .collect::<HashMap<_, _>>();
    let mut out = vec![];
    for v in slots.into_iter().flatten() {
        if let Some(k) = v.value["_code_external_marker"].as_i64()
            && let Some(label) = markers.remove(&k)
        {
            out.push(label)
        }
        out.push(v);
    }
    out
}
/// 顺序已经确定后再还原独立底图与标题，仅测试快照需要保留图注和父对象的引用。
pub(crate) fn finish(
    bs: Vec<Assembled>,
    mut order: Vec<usize>,
    p: &mut Prepared,
) -> Vec<Assembled> {
    columns(&bs, &mut order, p, false);
    columns(&bs, &mut order, p, true);
    let selected = order
        .iter()
        .enumerate()
        .filter_map(|(n, &i)| (bs[i].value["_reference_group"].as_i64()? < 0).then_some(n))
        .collect();
    reorder(&mut order, selected, |i| [bs[i].bbox()[1], 0., 0.]);
    #[cfg(feature = "validation")]
    let bs = {
        let mut bs = bs;
        for i in 0..bs.len() {
            if let Some(n) = bs[i].value["_annotation_band_parent"].as_u64()
                && let Some(parent) = bs.iter().filter(|v| v.kind() == "image").nth(n as usize)
            {
                let mut value = parent.value.clone();
                value.as_object_mut().unwrap().remove("_callout_underlay");
                bs[i].value["_annotation_band_parent"] = value;
            }
        }
        bs
    };
    let mut uses = vec![0usize; bs.len()];
    for &i in &order {
        uses[i] += 1;
    }
    let mut slots = bs.into_iter().map(Some).collect::<Vec<_>>();
    let mut out = Vec::with_capacity(order.len());
    for i in order {
        uses[i] -= 1;
        let mut v = if uses[i] > 0 {
            slots[i].as_ref().unwrap().clone()
        } else {
            slots[i].take().unwrap()
        };
        if let Some(layer) = v.value.as_object_mut().unwrap().remove("_callout_underlay")
            && layer.is_object()
        {
            out.push(Assembled::plain(layer))
        }
        out.push(v);
    }
    markers(backdrop::materialize(out, std::mem::take(&mut p.backdrops)))
}
