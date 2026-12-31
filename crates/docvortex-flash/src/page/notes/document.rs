//! 文档级页眉、页脚和页码关系。各规则只修改已经获得支持的角色。
use super::*;
use num_bigint::BigInt;
use serde_json::Value;
pub(crate) mod ruled;
pub(crate) mod trailing;

/// 转正后交换横、纵方向的页面尺寸。
fn size(p: &Prepared, angle: i32) -> Size {
    if matches!(angle, 90 | 270) {
        [p.size[1], p.size[0]]
    } else {
        p.size
    }
}
/// 取固定块的原始绝对坐标，忽略没有边界的块。
fn bbox(v: &Value) -> Option<Box4> {
    serde_json::from_value(v.get("bbox")?.clone()).ok()
}
/// 忽略没有标注角度的图形的旋转。
fn angle(v: &Value) -> i32 {
    (v["angle"].as_i64().unwrap_or(0) as i32).rem_euclid(360)
}
/// 将相同版面位置且形态完全相同的页缘矢量公式恢复为图像装饰。
pub(crate) fn decorations(pages: &mut [Prepared]) {
    let mut groups = BTreeMap::<(String, [i64; 4]), Vec<(usize, usize)>>::new();
    for (n, p) in pages.iter().enumerate() {
        for (i, v) in p.fixed.iter().enumerate() {
            if v["_vector_edge_decoration"] != true
                || v["_vector_shape"].as_array().is_none_or(|a| a.is_empty())
            {
                continue;
            }
            let b = graphics::bbox(v);
            let bounds =
                std::array::from_fn(|j| (round(b[j] / p.size[j % 2], 2) * 100.).round() as i64);
            groups
                .entry((v["_vector_shape"].to_string(), bounds))
                .or_default()
                .push((n, i));
        }
    }
    for pairs in groups.values() {
        if pairs.first().unwrap().0 != pairs.last().unwrap().0 {
            for &(n, i) in pairs {
                pages[n].fixed[i]["type"] = "image".into()
            }
        }
    }
}
/// 遍历完整拼写且允许共享中间词首，只有同文档已出现过的后半词才能跨行连接。
pub(crate) fn hyphens(pages: &mut [Prepared]) {
    if !pages
        .iter()
        .any(|p| p.lines.iter().any(|l| l.text.ends_with('‑')))
    {
        return;
    }
    let mut words = BTreeMap::<String, BTreeSet<String>>::new();
    let start = re!(r"\b([a-zA-Z]+)‑");
    for l in pages
        .iter()
        .flat_map(|p| &p.lines)
        .filter(|l| l.text.contains('‑'))
    {
        for c in start.captures_iter(&l.text) {
            let after = &l.text[c.get(0).unwrap().end()..];
            if let Some(tail) = re!(r"^[a-zA-Z]+\b").find(after) {
                words
                    .entry(c[1].to_ascii_lowercase())
                    .or_default()
                    .insert(tail.as_str().to_ascii_lowercase());
            }
        }
    }
    for l in pages
        .iter_mut()
        .flat_map(|p| &mut p.lines)
        .filter(|l| l.text.ends_with('‑'))
    {
        if let Some(prefix) = re!(r"\b([a-zA-Z]+)‑$").captures(&l.text)
            && let Some(tails) = words.get(&prefix[1].to_ascii_lowercase())
        {
            l.attested_hyphen_tails.clone_from(tails)
        }
    }
}
/// 匹配尺寸相近且交并比至少九成的页眉图形。
fn same_header(a: Box4, b: Box4) -> bool {
    for (x, y) in [(width(a), width(b)), (height(a), height(b))] {
        if x.min(y) <= 0. || x.max(y) / x.min(y) > 1.1 {
            return false;
        }
    }
    let intersection =
        (a[2].min(b[2]) - a[0].max(b[0])).max(0.) * (a[3].min(b[3]) - a[1].max(b[1])).max(0.);
    let area = geo::area(a) + geo::area(b) - intersection;
    area > 0. && intersection / area >= 0.9
}
/// 压缩页眉候选的连通分量路径。
fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i]
    }
    i
}
/// 首页保留独立封面，其余页面要求三页同一位置且相邻间隔不超过两页。
pub(crate) fn visual(pages: &mut [Prepared]) {
    let mut cs = vec![];
    for (n, p) in pages.iter().enumerate().skip(1) {
        let [w, h] = p.size;
        if w <= 0. || h <= 0. {
            continue;
        }
        for (i, v) in p.fixed.iter().enumerate() {
            if v["type"] == "image"
                && let Some([x, y, r, b]) = geo::clip(bbox(v), p.size)
                && b <= 0.12 * h
            {
                cs.push((n, i, [x / w, y / h, r / w, b / h], angle(v)))
            }
        }
    }
    if cs.len() < 3 {
        return;
    }
    let mut parent = (0..cs.len()).collect::<Vec<_>>();
    for (i, &(n, _, b, a)) in cs.iter().enumerate() {
        for (j, &(m, _, c, d)) in cs.iter().enumerate().skip(i + 1) {
            if m > n + 2 {
                break;
            }
            if m > n && a == d && same_header(b, c) {
                let left = root(&mut parent, i);
                let right = root(&mut parent, j);
                parent[right] = left;
            }
        }
    }
    let mut support = HashMap::<usize, HashSet<usize>>::new();
    for (i, &(n, ..)) in cs.iter().enumerate() {
        support.entry(root(&mut parent, i)).or_default().insert(n);
    }
    for (i, &(n, j, ..)) in cs.iter().enumerate() {
        if support[&root(&mut parent, i)].len() >= 3 {
            pages[n].fixed[j]["type"] = "header".into()
        }
    }
}
/// 为每个页码轨迹累计允许隔一页的连续支持度，再按分隔线和靠外程度裁决同页冲突。
fn resolve(pages: &mut [Prepared]) {
    type Track = (i32, bool, BigInt);
    type Member = (usize, Box4, Track);
    let mut tracks = BTreeMap::<Track, BTreeSet<usize>>::new();
    let mut groups = BTreeMap::<(usize, i32, bool), Vec<Member>>::new();
    for (n, p) in pages.iter().enumerate() {
        for (i, l) in p
            .lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.semantic_type.as_deref() == Some("page_number"))
        {
            let Some(number) = margins::number(&l.text) else {
                continue;
            };
            let b = l.local(p.size);
            let y = cy(b) / size(p, l.angle)[1];
            if y > 0.3 && y < 0.7 {
                continue;
            }
            let key = (l.angle, y <= 0.3, BigInt::from(number) - n);
            tracks.entry(key.clone()).or_default().insert(n);
            groups
                .entry((n, key.0, key.1))
                .or_default()
                .push((i, b, key));
        }
    }
    let mut support = HashMap::new();
    for (key, indices) in tracks {
        let indices = indices.into_iter().collect::<Vec<_>>();
        for chain in indices.chunk_by(|&a, &b| b <= a + 2) {
            for &n in chain {
                support.insert((key.clone(), n), chain.len());
            }
        }
    }
    for ((n, a, top), members) in groups {
        if members.len() < 2 {
            continue;
        }
        let p = &mut pages[n];
        if let [one, two] = members.as_slice() {
            let (left, right) = if one.1[0] <= two.1[0] {
                (one, two)
            } else {
                (two, one)
            };
            let [w, h] = size(p, a);
            if w > h
                && &right.2.2 - &left.2.2 == BigInt::from(1)
                && cx(right.1) - cx(left.1) > 0.35 * w
                && axis_overlap(left.1, right.1, 1, true) >= 0.8
            {
                continue;
            }
        }
        let rule = if top {
            ruled::separator(p, a, &members.iter().map(|m| m.1).collect::<Vec<_>>())
        } else {
            None
        };
        let score = |m: &Member| {
            (
                rule.is_some_and(|y| m.1[3] <= y),
                support[&(m.2.clone(), n)],
                if top { -cy(m.1) } else { cy(m.1) },
            )
        };
        let best = members
            .iter()
            .rev()
            .max_by(|x, y| score(x).partial_cmp(&score(y)).unwrap())
            .unwrap()
            .0;
        for (i, ..) in members {
            if i != best {
                p.lines[i].semantic_type = None
            }
        }
    }
}
/// 使用正文合并后的行重新识别页边文字，已匹配的原始角色仍保留。
pub(crate) fn repeated(pages: &mut [Prepared]) {
    if pages.len() < 2 {
        return;
    }
    let lines = pages
        .iter()
        .map(|p| (p.lines.as_slice(), p.size, p.drawings.as_slice()))
        .collect::<Vec<_>>();
    for (n, i, role) in margins::classify(&lines, false) {
        pages[n].lines[i].semantic_type = Some(role.into())
    }
    resolve(pages)
}
/// 把从同一视觉行拆出的成员按角度和行号分组。
fn splits(p: &Prepared, free: bool) -> BTreeMap<(i32, usize), Vec<usize>> {
    let mut map = BTreeMap::<_, Vec<_>>::new();
    for (i, l) in p.lines.iter().enumerate() {
        if let Some(id) = l.visual_row_id
            && l.split_from_row
            && (!free || l.semantic_type.is_none())
        {
            map.entry((l.angle, id)).or_default().push(i)
        }
    }
    map
}
/// 已有页码或重复页边文字能够证明同一视觉行的未分类伙伴归属。
pub(crate) fn companions(p: &mut Prepared) {
    for ((a, _), ids) in splits(p, false) {
        let h = size(p, a)[1];
        let mean = exact_mean(
            &ids.iter()
                .map(|&i| cy(p.lines[i].local(p.size)))
                .collect::<Vec<_>>(),
        );
        let role = if mean <= 0.1 * h {
            "header"
        } else if mean >= 0.9 * h {
            "footer"
        } else {
            continue;
        };
        if ids.iter().any(|&i| {
            p.lines[i]
                .semantic_type
                .as_deref()
                .is_some_and(|s| s == "page_number" || s == role)
        }) {
            for i in ids {
                p.lines[i].semantic_type.get_or_insert_with(|| role.into());
            }
        }
    }
}
/// 单页文档没有重复证据，要求顶部复合行小于正文并且有靠右对齐的短成员。
pub(crate) fn compound(pages: &mut [Prepared]) {
    let [p] = pages else { return };
    if p.size.iter().any(|&v| v <= 0.) {
        return;
    }
    for ((a, _), ids) in splits(p, true) {
        if ids.len() < 2 {
            continue;
        }
        let [w, h] = size(p, a);
        let items = ids
            .iter()
            .map(|&i| Row::at(i, &p.lines[i], p.size))
            .collect::<Vec<_>>();
        let b = union(items.iter().map(|r| r.b)).unwrap();
        if b[1] < 0. || b[3] > 0.05 * h {
            continue;
        }
        let body = p
            .lines
            .iter()
            .enumerate()
            .filter(|(i, l)| l.semantic_type.is_none() && l.angle == a && !ids.contains(i))
            .map(|(i, l)| Row::at(i, l, p.size))
            .filter(|r| {
                r.b[1] >= 0.05 * h && r.width() >= 0.3 * w && axis_overlap(b, r.b, 0, true) >= 0.2
            })
            .collect::<Vec<_>>();
        if body.len() < 3 {
            continue;
        }
        let em = items.iter().map(|r| r.h).fold(0., f64::max);
        if em > 0.85 * median(body.iter().map(|r| r.h).collect()) {
            continue;
        }
        let right = median(body.iter().map(|r| r.b[2]).collect());
        if items.iter().any(|r| {
            r.width() <= (4. * em).max(0.12 * w) && (r.b[2] - right).abs() <= 3f64.max(0.02 * w)
        }) {
            for i in ids {
                p.lines[i].semantic_type = Some("header".into())
            }
        }
    }
}
/// 按原有先后顺序消费跨页证据，不让页边文字反向影响正文统计。
pub(crate) fn classify(pages: &mut [Prepared]) {
    visual(pages);
    repeated(pages);
    for p in &mut *pages {
        companions(p)
    }
    compound(pages);
    for p in &mut *pages {
        ruled::header(p);
        ruled::footer(p);
        ruled::outer(p);
        trailing::after(p);
    }
    trailing::first(pages)
}
