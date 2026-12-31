//! 单独编号触发的图注带及带有矢量分隔线的符号图例。
use super::*;
/// 图下符号表先按物理行归并，再用大横向间隔切开相邻栏目。
fn legend_rows(blocks: &[Assembled], mut ids: Vec<usize>, h: f64) -> Vec<Vec<usize>> {
    let key = |i: usize| {
        let b = blocks[i].bbox();
        [cy(b), b[0]]
    };
    ids.sort_by(|&i, &j| key(i).partial_cmp(&key(j)).unwrap());
    let mut physical = Vec::<Vec<usize>>::new();
    for i in ids {
        if let Some(group) = physical
            .iter_mut()
            .rev()
            .find(|v| (key(v[0])[0] - key(i)[0]).abs() < 0.65 * h)
        {
            group.push(i);
        } else {
            physical.push(vec![i]);
        }
    }
    let mut rows = vec![];
    for mut row in physical {
        row.sort_by(|&i, &j| blocks[i].bbox()[0].total_cmp(&blocks[j].bbox()[0]));
        for part in row.chunk_by(|&i, &j| blocks[j].bbox()[0] - blocks[i].bbox()[2] <= 3. * h) {
            rows.push(part.to_vec());
        }
    }
    rows
}
/// 从三次以上重复的左缘推断真实图例栏，孤立字母不参与左缘估计。
fn columns(blocks: &[Assembled], rows: &[Vec<usize>], h: f64) -> Vec<f64> {
    let mut x = rows
        .iter()
        .filter_map(|r| {
            let p = &blocks[r[0]];
            (p.text().chars().count() > 2).then(|| p.bbox()[0])
        })
        .collect::<Vec<_>>();
    x.sort_by(f64::total_cmp);
    let mut cols = Vec::<Vec<f64>>::new();
    for v in x {
        if let Some(c) = cols.last_mut()
            && v - median(c.clone()) <= 1.5 * h
        {
            c.push(v)
        } else {
            cols.push(vec![v])
        }
    }
    cols.into_iter()
        .filter(|v| v.len() >= 3)
        .map(median)
        .collect()
}
/// 编号在图上方时，图下有明确横线和三个以上单字母才装配图例。
fn legend(
    blocks: &mut Vec<Assembled>,
    removed: &mut BTreeSet<usize>,
    image: usize,
    rules: &[PdfDrawingLine],
    band: [f64; 3],
    h: f64,
) {
    let [left, right, bottom] = band;
    let Some(end) = rules
        .iter()
        .filter(|r| {
            r.orientation == Orientation::Horizontal
                && r.bbox[1] > bottom
                && width(r.bbox) >= 0.8 * (right - left)
                && (r.bbox[0] - left).abs() < 2. * h
        })
        .map(|r| r.bbox[1])
        .reduce(f64::min)
    else {
        return;
    };
    let ids = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            (!removed.contains(&i)
                && !p.members.is_empty()
                && matches!(p.kind(), "text" | "paragraph_title")
                && (bottom..end).contains(&p.bbox()[1])
                && (left - h..right).contains(&p.bbox()[0]))
            .then_some(i)
        })
        .collect::<Vec<_>>();
    if ids
        .iter()
        .filter(|&&i| {
            let text = blocks[i].text().trim();
            text.chars().count() == 1 && text.chars().all(ucd::is_alpha)
        })
        .nth(2)
        .is_none()
    {
        return;
    }
    let headings = ids
        .iter()
        .filter(|&&i| blocks[i].kind() == "paragraph_title")
        .map(|&i| blocks[i].bbox()[1])
        .collect::<Vec<_>>();
    let rows = legend_rows(blocks, ids, h);
    let stable = columns(blocks, &rows, h);
    for row in rows {
        let mut note = group(blocks, &row, true);
        note.value["type"] = json!("footnote");
        note.value["_annotation_band_parent"] = json!(image);
        let b = note.bbox();
        if stable.len() >= 2 && width(b) < 0.65 * (right - left) {
            let section = headings
                .iter()
                .copied()
                .filter(|&y| y <= b[1] + 0.25 * h)
                .fold(bottom, f64::max);
            let lane = if row.iter().any(|&i| blocks[i].kind() == "paragraph_title") {
                left - h
            } else {
                *stable
                    .iter()
                    .min_by(|&&x, &&y| (x - b[0]).abs().total_cmp(&(y - b[0]).abs()))
                    .unwrap()
            };
            note.value["_legend_sort_band"] = json!([section, lane]);
        }
        blocks.push(note);
        removed.extend(row);
    }
}
/// 以单独编号锚定图像，按下缘宽度和行距吸收连续图注，禁止把第二条题注或来源作为正文。
pub(crate) fn recover(blocks: &mut Vec<Assembled>, rules: &[PdfDrawingLine]) {
    let images = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (b.kind() == "image").then_some(i))
        .collect::<Vec<_>>();
    let mut removed = BTreeSet::new();
    for (image, index) in images.into_iter().enumerate() {
        let bounds = blocks[index].bbox();
        let em = |p: &Assembled| p.em(depth(p.bbox()));
        let distance = |b: Box4| (b[3] - bounds[1]).abs().min((b[1] - bounds[3]).abs());
        let Some((seed,p))=blocks.iter().enumerate().filter(|(_,v)|{
            if v.members.is_empty()||v.bbox()[0]>=bounds[2]||!strong(v.text())||!re!(r"(?i)^\s*(?:fig(?:ure)?\.?|diagram|图)\s*(?:\d+[A-Za-z]?|[IVX]+)[.:：]?\s*$").is_match(v.text()){return false}
            (v.bbox()[3]-bounds[1]).abs()<1.5*em(v)||(0.0..4.*em(v)).contains(&(v.bbox()[1]-bounds[3]))
        }).min_by(|(_,a),(_,b)|distance(a.bbox()).total_cmp(&distance(b.bbox())))else{continue};
        let h = em(p);
        let leading = p.bbox()[3] <= bounds[1] + h;
        blocks[seed].value["type"] = json!("caption");
        blocks[seed].value["_annotation_band_parent"] = json!(image);
        let mut candidates = blocks
            .iter()
            .enumerate()
            .filter_map(|(i, v)| {
                (i != index
                    && !removed.contains(&i)
                    && !v.members.is_empty()
                    && matches!(
                        v.kind(),
                        "text" | "paragraph_title" | "caption" | "footnote"
                    )
                    && v.bbox()[1] >= bounds[3] - 0.25 * h
                    && geo::axis_overlap(v.bbox(), bounds, 0, true) >= 0.5)
                    .then_some(i)
            })
            .collect::<Vec<_>>();
        if candidates.is_empty() {
            continue;
        }
        let key = |i: usize| {
            let b = blocks[i].bbox();
            [b[1], b[0]]
        };
        candidates.sort_by(|&i, &j| key(i).partial_cmp(&key(j)).unwrap());
        let first = blocks[if leading { candidates[0] } else { seed }].bbox();
        if first[1] - bounds[3] > 4. * h {
            continue;
        }
        let (left, mut right, mut bottom) = (first[0], first[2].max(bounds[2]), first[1]);
        if !leading {
            for &i in &candidates {
                let b = blocks[i].bbox();
                if b[1] <= first[3] + h {
                    right = right.max(b[2]);
                }
            }
        }
        let mut ids = vec![];
        for i in candidates {
            let p = &blocks[i];
            let b = p.bbox();
            if b[0] < left - h || b[2] > right + h {
                continue;
            }
            if b[1] - bottom > 1.4 * h
                || leading && width(b) < 0.65 * (right - left)
                || i != seed && strong(p.text())
                || strong_note(p.text())
            {
                break;
            }
            ids.push(i);
            bottom = bottom.max(b[3]);
        }
        if ids.is_empty() {
            continue;
        }
        let mut merged = group(blocks, &ids, false);
        merged.value["content"] = json!(assembly::members::reassemble(
            &merged.members,
            merged.text()
        ));
        merged.value["type"] = json!("caption");
        merged.value["_annotation_band_parent"] = json!(image);
        removed.extend(ids);
        blocks.push(merged);
        if leading {
            legend(blocks, &mut removed, image, rules, [left, right, bottom], h);
        }
    }
    let mut i = 0;
    blocks.retain(|_| {
        i += 1;
        !removed.contains(&(i - 1))
    });
}
