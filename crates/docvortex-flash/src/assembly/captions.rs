//! 图注可跨多行，但带标签的来源、字号改变和正文重新起排各自保留边界。
use super::{merge::*, *};
/// 原始文本进入块级重排后，成员改按页面左上角稳定排序。
fn ordered(b: &Assembled) -> Vec<&Item> {
    let mut ls = b.members.iter().collect::<Vec<_>>();
    ls.sort_by(|x, y| {
        x.bbox[1]
            .total_cmp(&y.bbox[1])
            .then_with(|| x.bbox[0].total_cmp(&y.bbox[0]))
    });
    ls
}
/// 图下的资料来源、数据来源和恢复正文字号的位置都要分开。
pub(crate) fn notes(blocks: Vec<Assembled>, images: &[Box4]) -> Vec<Assembled> {
    if images.is_empty() {
        return blocks;
    }
    let mut out = vec![];
    let label = re!(r"(?i)^\s*(?:notes?|注|备注|sources?|资料来源|数据来源|来源)\s*[:：]");
    for b in blocks {
        if b.kind() != "text" || b.members.len() < 2 {
            out.push(b);
            continue;
        }
        let ls = ordered(&b);
        let h = members::typical(&b.members);
        if !label.is_match(&ls[0].text)
            || !images.iter().any(|&v| {
                (0.0..=6. * h).contains(&(b.bbox()[1] - v[3]))
                    && geo::axis_overlap(b.bbox(), v, 0, true) >= 0.65
            })
        {
            out.push(b);
            continue;
        }
        let mut cuts = vec![0];
        let mut body = false;
        for (i, l) in ls.iter().enumerate().skip(1) {
            let starts = !body
                && l.height(l.bbox) >= 1.2 * ls[0].height(ls[0].bbox)
                && !label.is_match(&l.text);
            if starts
                || re!(r"(?i)^\s*(?:sources?|资料来源|数据来源|来源)\s*[:：]").is_match(&l.text)
            {
                cuts.push(i);
            }
            body |= starts;
        }
        if cuts.len() == 1 {
            out.push(b);
            continue;
        }
        cuts.push(ls.len());
        for w in cuts.windows(2) {
            let members = ls[w[0]..w[1]].iter().copied().cloned().collect::<Vec<_>>();
            let mut value = b.value.clone();
            value["bbox"] = json!(union(members.iter().map(|l| l.bbox)));
            value["content"] = json!(members::reassemble(&members, ""));
            value["_local_line_bboxes"] = json!(members.iter().map(|l| l.bbox).collect::<Vec<_>>());
            value["_local_output_line_bboxes"] =
                json!(members.iter().map(Item::ink).collect::<Vec<_>>());
            value["_line_heights"] =
                json!(members.iter().map(|l| l.height(l.bbox)).collect::<Vec<_>>());
            value["_font_signatures"] = json!(
                members
                    .iter()
                    .filter_map(|l| l.font_signature.as_ref())
                    .collect::<BTreeSet<_>>()
            );
            out.push(Assembled { members, value });
        }
    }
    out
}
/// 同行相邻图可共同提供图注锚点，单独的每张图仍保留候选资格。
fn image_groups(images: &[Box4], h: f64) -> Vec<Box4> {
    let mut all = images.to_vec();
    let mut remaining = images.to_vec();
    while let Some(first) = remaining.pop() {
        let mut peers = vec![first];
        let mut i = 0;
        while i < peers.len() {
            let a = peers[i];
            remaining.retain(|&b| {
                if overlap(a, b) >= 0.7 && a[0].max(b[0]) - a[2].min(b[2]) <= 2. * h {
                    peers.push(b);
                    false
                } else {
                    true
                }
            });
            i += 1;
        }
        if peers.len() >= 2 {
            all.extend(union(peers));
        }
    }
    all
}
/// 候选图注的水平覆盖、中心和距图底边的距离都要符合图幅。
fn anchor(a: Box4, b: Box4, h: f64, max: f64) -> bool {
    let (x, y) = (width(a).max(0.1), width(b).max(0.1));
    cy(a) >= b[3] - 0.25 * h
        && a[1] - b[3] <= max * h
        && geo::axis_overlap(a, b, 0, true) >= 0.35
        && (cx(a) - cx(b)).abs() <= 0.35 * x.max(y)
        && x <= 1.75 * y
}
/// 图注末端净空相对内部行距突变，且有字高或字体证据时视为下一段。
fn structural(p: &Assembled, q: &Assembled) -> bool {
    let rows = |b: &Assembled| {
        let mut v = b.local_rows().zip(b.heights()).collect::<Vec<_>>();
        v.sort_by(|x, y| {
            x.0[1]
                .total_cmp(&y.0[1])
                .then_with(|| x.0[0].total_cmp(&y.0[0]))
        });
        v
    };
    if [p, q]
        .iter()
        .any(|v| v.count() == 0 || v.count() != v.array("_line_heights").len())
    {
        return false;
    }
    let first = rows(p);
    let last = rows(q);
    let (Some(&(a, x)), Some(&(b, y))) = (first.last(), last.first()) else {
        return false;
    };
    let gaps = first
        .windows(2)
        .map(|w| (w[1].0[1] - (w[0].0[1] + w[0].1)).max(0.))
        .collect::<Vec<_>>();
    let (regular, mad) = if gaps.is_empty() {
        (0., 0.)
    } else {
        let m = median(gaps.clone());
        (m, median(gaps.iter().map(|v| (v - m).abs()).collect()))
    };
    b[1] - (a[1] + x) > regular + (0.75 * x.max(y)).max(3. * mad)
        && (x.max(y) / x.min(y).max(0.1) >= 1.12 || p.font_conflict(q))
}
/// 居中短尾允许栏宽变化，显著增大的字号、粗体标题和署名后的受保护段落不能续接。
pub(crate) fn matches(p: &Assembled, q: &Assembled, h: f64) -> bool {
    if q.flag("_protected_hard_break_before") && p.text().trim_end().ends_with([')', '）']) {
        return false;
    }
    let (a, b) = (p.bbox(), q.bbox());
    let g = b[1] - a[3];
    let dx = (cx(b) - cx(a)).abs();
    let ratio = geo::axis_overlap(a, b, 0, true);
    let em = p.em(h);
    let short =
        (1..=2).contains(&q.array("_line_heights").len()) && q.heights().all(|v| v <= 1.1 * em);
    if q.kind() == "paragraph_title"
        && (!short
            || !p
                .array("_font_signatures")
                .iter()
                .any(|f| q.array("_font_signatures").contains(f))
            || q.members
                .iter()
                .any(|l| l.dominant_font_weight.unwrap_or(0.) >= 600.))
    {
        return false;
    }
    let centered = short
        && b[0] >= a[0] - 0.25 * em
        && b[2] <= a[2] + 0.25 * em
        && dx <= 2. * em
        && (-0.25 * em..=0.5 * em).contains(&g);
    if b[0] < a[0] - h && dx > 0.25 * width(a).max(width(b))
        || !centered && !p.same_lane(q, h) && (ratio < 0.75 || (a[0] - b[0]).abs() > h)
        || cy(b) <= cy(a)
        || structural(p, q)
        || !q.array("_line_heights").is_empty()
            && q.heights().all(|x| x >= 1.15 * em)
            && g >= 0.5 * em
    {
        return false;
    }
    let limit = if q.text().trim_start().starts_with(['(', '（']) {
        em
    } else {
        0.5 * h
    };
    g <= limit && ratio >= 0.35 && (centered || !p.font_conflict(q))
}
/// 一轮中每个尾块按垂直距离、中心距离和原序号选择唯一图注。
fn pass(
    blocks: Vec<Assembled>,
    images: &[Box4],
    grids: &[Box4],
    continuation: bool,
) -> Vec<Assembled> {
    let ids = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            (matches!(v.kind(), "text" | "paragraph_title") && v.value["content"].is_string())
                .then_some(i)
        })
        .collect::<Vec<_>>();
    let heights = ids
        .iter()
        .flat_map(|&i| blocks[i].heights())
        .collect::<Vec<_>>();
    let h = if heights.is_empty() {
        1.
    } else {
        median(heights)
    };
    let groups = image_groups(images, h);
    let seeds = ids
        .iter()
        .copied()
        .filter(|&i| {
            let p = &blocks[i];
            pattern!(CAPTION).is_match(p.text().trim())
                && !(continuation && complete(p.text()))
                && (groups.iter().any(|&b| anchor(p.bbox(), b, h, 2.5))
                    || re!(r"(?i)\b(?:graph|chart|plot)\b").is_match(p.text())
                        && grids.iter().any(|&b| anchor(p.bbox(), b, h, 4.)))
        })
        .collect::<BTreeSet<_>>();
    if seeds.is_empty() {
        return blocks;
    }
    let mut assignments = BTreeMap::<usize, Vec<usize>>::new();
    for j in ids {
        if seeds.contains(&j) {
            continue;
        }
        let b = blocks[j].bbox();
        if let Some((_, _, i)) = seeds
            .iter()
            .filter(|&&i| matches(&blocks[i], &blocks[j], h))
            .map(|&i| {
                let a = blocks[i].bbox();
                (cy(b) - cy(a), (cx(b) - cx(a)).abs(), i)
            })
            .min_by(|a, b| a.partial_cmp(b).unwrap())
        {
            assignments.entry(i).or_insert_with(|| vec![i]).push(j);
        }
    }
    let mut changes = Merges::default();
    for (i, ids) in assignments {
        changes.used.extend(ids.iter().copied());
        changes.replacements.insert(i, group(&blocks, &ids, false));
    }
    changes.finish(blocks)
}
/// 每一轮至少消去一个尾块；首轮之后不再延长已收句的说明。
pub(crate) fn captions(
    mut blocks: Vec<Assembled>,
    images: &[Box4],
    grids: &[Box4],
) -> Vec<Assembled> {
    let mut continuation = false;
    while !images.is_empty() {
        let n = blocks.len();
        blocks = pass(blocks, images, grids, continuation);
        if blocks.len() == n {
            break;
        }
        continuation = true;
    }
    blocks
}

/// 以图注的左侧为局部正文方向，左右绕排复用同一套几何验证。
fn around(
    blocks: &[(usize, Assembled)],
    index: usize,
    caption: Box4,
    images: &[Box4],
    size: Size,
) -> Result<Option<(BTreeSet<usize>, Vec<Assembled>)>> {
    let (id, b) = &blocks[index];
    if b.kind() != "text"
        || b.members.len() < 3
        || b.members
            .iter()
            .any(|l| l.angle != 0 || l.paragraph_group.is_some() || l.semantic_type.is_some())
    {
        return Ok(None);
    }
    let h = members::typical(&b.members);
    if !images.iter().any(|&v| {
        (0.0..=3. * h).contains(&(caption[1] - v[3]))
            && geo::axis_overlap(caption, v, 0, true) >= 0.75
    }) {
        return Ok(None);
    }
    let lines = ordered(b);
    let right = lines[0].bbox[0] >= caption[2] - 0.25 * h;
    let local = |b: Box4| {
        if right {
            [size[0] - b[2], b[1], size[0] - b[0], b[3]]
        } else {
            b
        }
    };
    let obstacle = local(caption);
    let Some(split) = lines.iter().position(|l| {
        l.bbox[1] >= caption[3] - 0.25 * h && local(l.bbox)[2] > obstacle[0] + 3. * h
    }) else {
        return Ok(None);
    };
    if split < 2 {
        return Ok(None);
    }
    let mut narrow = lines[..split].to_vec();
    let tail = &lines[split..];
    let area = |members: &[&Item]| union(members.iter().map(|l| local(l.bbox))).unwrap();
    let mut nb = area(&narrow);
    let tb = local(tail[0].bbox);
    if nb[2] > obstacle[0] + 0.25 * h
        || nb[3] <= caption[1]
        || !(caption[3] - 0.25 * h..=caption[3] + h).contains(&tb[1])
        || (tb[0] - nb[0]).abs() > 0.5 * h
        || width(tb) < 1.5 * width(nb)
    {
        return Ok(None);
    }
    let mut used = BTreeSet::from([*id]);
    let mut first = b;
    while ![
        "_explicit_break_before",
        "_rule_break_before",
        "_geometry_break_before",
    ]
    .iter()
    .any(|k| first.flag(k))
    {
        let Some((k, p)) = blocks
            .iter()
            .rev()
            .filter(|(k, p)| {
                if used.contains(k) || p.kind() != "text" || p.members.is_empty() {
                    return false;
                }
                let a = local(p.bbox());
                (a[0] - nb[0]).abs() <= 0.5 * h
                    && a[2] <= obstacle[0] + 0.25 * h
                    && (0.0..=0.6 * h).contains(&(nb[1] - a[3]))
            })
            .max_by(|a, b| a.1.bbox()[3].total_cmp(&b.1.bbox()[3]))
        else {
            break;
        };
        let end = p.members.last().unwrap();
        if end.paragraph_terminal || complete(p.text()) || !end.title_compatible(narrow[0]) {
            break;
        }
        used.insert(*k);
        narrow.splice(..0, p.members.iter());
        nb = area(&narrow);
        first = p;
    }
    let rebuild = |ls: &[&Item]| {
        build(
            &ls.iter().copied().cloned().collect::<Vec<_>>(),
            size,
            Options::default(),
        )
    };
    let mut rebuilt = rebuild(&narrow)?;
    let mut rest = rebuild(tail)?;
    if let Some(first) = rest.first_mut() {
        first.value["_geometry_break_before"] = json!(true);
    }
    rebuilt.extend(rest);
    for v in &mut rebuilt {
        v.value["_geometry_barriers"] = json!([caption]);
    }
    Ok(Some((used, rebuilt)))
}
/// 图注侧方的窄行与图注下方恢复通栏的正文分别重建，按本轮对象身份消除旧段。
pub(crate) fn wrap(blocks: Vec<Assembled>, images: &[Box4], size: Size) -> Result<Vec<Assembled>> {
    if images.is_empty() {
        return Ok(blocks);
    }
    let captions = blocks
        .iter()
        .enumerate()
        .filter(|(_, b)| pattern!(CAPTION).is_match(b.text()))
        .map(|(i, b)| (i, b.bbox()))
        .collect::<Vec<_>>();
    if captions.is_empty() {
        return Ok(blocks);
    }
    let mut next = blocks.len();
    let mut output = blocks.into_iter().enumerate().collect::<Vec<_>>();
    for (id, caption) in captions {
        let candidates = output
            .iter()
            .filter_map(|(i, b)| {
                (*i != id && b.kind() == "text" && b.members.len() >= 3).then_some(*i)
            })
            .collect::<Vec<_>>();
        for i in candidates {
            let Some(n) = output.iter().position(|v| v.0 == i) else {
                continue;
            };
            if let Some((used, rebuilt)) = around(&output, n, caption, images, size)? {
                output.retain(|v| !used.contains(&v.0));
                for b in rebuilt {
                    output.push((next, b));
                    next += 1;
                }
            }
        }
    }
    Ok(output.into_iter().map(|(_, v)| v).collect())
}
