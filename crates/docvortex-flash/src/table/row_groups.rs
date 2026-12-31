//! 从阶梯横线或重复首列分组推断纵向合并范围。
use super::*;
use body::Slots;
type Span = (f64, f64);
/// 合并横向投影，每列至少有两行提供独立文字。
fn columns(rows: &[Row], em: f64) -> Option<Vec<Span>> {
    let mut intervals = rows
        .iter()
        .flat_map(|r| {
            r.tokens
                .iter()
                .map(move |t| (t.bbox[0], t.bbox[2], r.row_index))
        })
        .collect::<Vec<_>>();
    intervals.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mut out = Vec::<(f64, f64, HashSet<usize>)>::new();
    for (l, r, i) in intervals {
        if let Some(last) = out.last_mut().filter(|g| l <= g.1 + 0.12 * em) {
            last.1 = last.1.max(r);
            last.2.insert(i);
        } else {
            out.push((l, r, HashSet::from([i])))
        }
    }
    if !(4..=20).contains(&out.len()) || out.iter().any(|v| v.2.len() < 2) {
        return None;
    }
    Some(out.into_iter().map(|v| (v.0, v.1)).collect())
}
/// 用最下层表头的字间距确认每条正文列缝，显式空格降低最小间距要求。
fn tracks(t: &Text, row: &Row, cols: &[Span], w: f64, em: f64) -> Option<Vec<f64>> {
    let mut g = t
        .glyphs
        .iter()
        .filter(|g| g.visual_row == row.row_index)
        .collect::<Vec<_>>();
    g.sort_by(|a, b| a.bbox[0].total_cmp(&b.bbox[0]));
    let gaps = g
        .windows(2)
        .filter_map(|p| {
            let (a, b) = (p[0].bbox[2], p[1].bbox[0]);
            (b - a
                >= if p[1].explicit_space_before {
                    0.25 * em
                } else {
                    0.5 * em
                })
            .then_some((a, b))
        })
        .collect::<Vec<_>>();
    let mut x = vec![0.];
    for p in cols.windows(2) {
        let mut usable = gaps
            .iter()
            .map(|&(a, b)| (p[0].1.max(a), p[1].0.min(b)))
            .filter(|&(a, b)| b - a >= 0.18 * em);
        let (a, b) = usable.next()?;
        if usable.next().is_some() {
            return None;
        }
        x.push((a + b) / 2.)
    }
    x.push(w);
    (g.iter()
        .map(|g| x.partition_point(|&v| v <= geo::center(g.bbox)[0]))
        .collect::<HashSet<_>>()
        .len()
        == cols.len())
    .then_some(x)
}
/// 在相邻记录间优先使用横线，其余空隙使用中点，未匹配横线禁止遗留。
fn edges(data: &[Span], mapped: &[(f64, usize)], top: f64, h: f64) -> Option<Vec<f64>> {
    let mut y = vec![top];
    let mut i = 0;
    for p in data.windows(2) {
        let (a, b) = (p[0].1, p[1].0);
        if a >= b {
            return None;
        }
        if i < mapped.len() && mapped[i].0 <= b {
            if mapped[i].0 < a {
                return None;
            }
            y.push(mapped[i].0);
            i += 1;
        } else {
            y.push((a + b) / 2.)
        }
    }
    y.push(h);
    (i == mapped.len()).then_some(y)
}
/// 只补写未被纵向合并覆盖的普通正文列。
fn append(specs: &mut Vec<Spec>, x: &[f64], y: &[f64], row: usize, col: usize) {
    for (i, p) in y.windows(2).enumerate() {
        for j in col..x.len() - 1 {
            specs.push(Spec::new(row + i, j, 1, 1, [x[j], p[0], x[j + 1], p[1]]))
        }
    }
}
/// 阶梯横线的起点限定每个描述列的跨度，描述文字应居中于相应记录。
fn stepped(
    rails: &[Rule],
    full: &HashSet<usize>,
    slots: &[Slots],
    cols: &[Span],
    x: &[f64],
    h: f64,
    em: f64,
) -> Option<Vec<Spec>> {
    let n = cols.len();
    let anchors = slots
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            (r.contains_key(&(n - 2)) && r.get(&(n - 1)).is_some_and(|v| numeric::value(&v.text)))
                .then_some(i)
        })
        .collect::<Vec<_>>();
    if anchors.len() < 6 {
        return None;
    }
    let mut suffix = n - 2;
    while suffix > 0
        && anchors
            .iter()
            .all(|&i| slots[i].contains_key(&(suffix - 1)))
    {
        suffix -= 1
    }
    if suffix == 0
        || slots
            .iter()
            .enumerate()
            .any(|(i, r)| anchors.binary_search(&i).is_err() && r.keys().any(|&c| c >= suffix))
    {
        return None;
    }
    let mut mapped = vec![];
    for (i, l) in rails.iter().enumerate().take(rails.len() - 1).skip(2) {
        let start = if full.contains(&i) {
            0
        } else {
            if l.end < cols[n - 1].1 - 0.25 * em {
                return None;
            }
            (1..=suffix).find(|&j| cols[j - 1].1 < l.start && l.start < cols[j].0)?
        };
        mapped.push((l.pos, start));
    }
    if mapped
        .iter()
        .filter_map(|v| (v.1 > 0).then_some(v.1))
        .collect::<HashSet<_>>()
        .len()
        != 1
    {
        return None;
    }
    let top = rails[1].pos;
    let data = anchors
        .iter()
        .map(|&i| {
            let b = union((suffix..n).map(|j| slots[i][&j].bbox));
            (b[1], b[3])
        })
        .collect::<Vec<_>>();
    if data.last()?.1 > rails.last()?.pos {
        return None;
    }
    let y = edges(&data, &mapped, top, h)?;
    let centers = data.iter().map(|(a, b)| (a + b) / 2.).collect::<Vec<_>>();
    let pitch = median(centers.windows(2).map(|p| p[1] - p[0]).collect());
    let mut specs = atomic(x, &[0., top]);
    for c in 0..suffix {
        let mut tokens = slots.iter().filter_map(|r| r.get(&c));
        let mut start = 0;
        let breaks = (1..data.len()).filter(|&i| {
            mapped
                .iter()
                .rev()
                .find(|v| v.0 == y[i])
                .is_some_and(|v| v.1 <= c)
        });
        for end in breaks.chain([data.len()]) {
            if end - start < 2 {
                return None;
            }
            let b = tokens.next()?.bbox;
            if !(y[start] <= b[1] && b[1] < b[3] && b[3] <= y[end]) {
                return None;
            }
            let expected = (centers[start] + centers[end - 1]) / 2.;
            let tol = (0.8 * em).min(if end - start == 2 {
                0.36 * pitch
            } else {
                0.55 * pitch
            });
            if (geo::center(b)[1] - expected).abs() > tol {
                return None;
            }
            specs.push(Spec::new(
                start + 1,
                c,
                end - start,
                1,
                [x[c], y[start], x[c + 1], y[end]],
            ));
            start = end;
        }
        if tokens.next().is_some() {
            return None;
        }
    }
    append(&mut specs, x, &y, 1, suffix);
    Some(specs)
}
/// 双层表头只允许明确居中的成对子项，不能跨越实线。
fn paired(header: &[Row], x: &[f64], v: &[Rule], bottom: f64, em: f64) -> Option<Vec<Spec>> {
    let [upper, lower] = header else { return None };
    let leaves = body::slots(lower, x)?;
    let cols = x.len() - 1;
    if leaves.len() != cols
        || !(2..=cols / 2).contains(&upper.tokens.len())
        || upper.bbox[3] >= lower.bbox[1]
    {
        return None;
    }
    let y = [0., (upper.bbox[3] + lower.bbox[1]) / 2., bottom];
    let centers = leaves
        .values()
        .map(|t| geo::center(t.bbox)[0])
        .collect::<Vec<_>>();
    let mut owned = HashSet::new();
    let mut specs = vec![];
    for token in &upper.tokens {
        let b = token.bbox;
        let center = geo::center(b)[0];
        let mut choices = centers.windows(2).enumerate().filter(|&(i, p)| {
            p[1] - p[0] >= 1.5 * em
                && (center - (p[0] + p[1]) / 2.).abs() <= 0.22 * em
                && x[i] <= b[0]
                && b[0] < b[2]
                && b[2] <= x[i + 2]
                && !v.iter().any(|l| {
                    p[0] < l.pos && l.pos < p[1] && l.start < upper.bbox[3] && upper.bbox[1] < l.end
                })
        });
        let (i, _) = choices.next()?;
        if i == 0 || choices.next().is_some() || !owned.insert(i) || !owned.insert(i + 1) {
            return None;
        }
        specs.push(spec(x, &y, 0, i, 1, i + 2))
    }
    specs.extend((0..cols).map(|j| spec(x, &y, usize::from(owned.contains(&j)), j, 2, j + 1)));
    Some(specs)
}
/// 跨行标签须独立于数值行，数值节距稳定且首列竖线贯穿整组。
fn stub(
    rows: &[Slots],
    cols: usize,
    top: f64,
    end: f64,
    x: f64,
    v: &[Rule],
    em: f64,
) -> Option<Vec<Span>> {
    let mut labels = vec![];
    let mut data = vec![];
    for row in rows {
        if let Some(&t) = row.get(&0) {
            labels.push(t)
        }
        let values = row.range(1..).map(|(_, v)| *v).collect::<Vec<_>>();
        if values.is_empty() {
            continue;
        }
        if values.len() != cols - 1 || !values.iter().all(|v| numeric::value(&v.text)) {
            return None;
        }
        let b = union(values.iter().map(|v| v.bbox));
        if !(top < b[1] && b[1] < b[3] && b[3] < end) {
            return None;
        }
        data.push((b[1], b[3]))
    }
    let &[label] = labels.as_slice() else {
        return None;
    };
    if data.len() < 3
        || !label.text.chars().any(ucd::is_alpha)
        || !(top < label.bbox[1] && label.bbox[1] < label.bbox[3] && label.bbox[3] < end)
    {
        return None;
    }
    let cy = geo::center(label.bbox)[1];
    let centers = data.iter().map(|(a, b)| (a + b) / 2.).collect::<Vec<_>>();
    let steps = centers.windows(2).map(|p| p[1] - p[0]).collect::<Vec<_>>();
    let step = median(steps.clone());
    let extent = centers.last()? - centers[0];
    if step < em
        || steps.iter().any(|s| (s - step).abs() > 0.18 * em)
        || cy < centers[0] + 0.2 * extent
        || cy > centers.last()? - 0.2 * extent
        || centers.iter().any(|p| (p - cy).abs() < 0.3 * em)
    {
        return None;
    }
    v.iter()
        .any(|l| {
            (l.pos - x).abs() <= 0.25 * em
                && l.start <= data[0].0
                && l.end >= data[data.len() - 1].1
        })
        .then_some(data)
}
/// 首列外沿的竖线必须落在共同列缝，不能穿过任何描绘文字。
fn stub_track(
    header: &[Row],
    rows: &[Row],
    cols: &[Span],
    v: &[Rule],
    top: f64,
    em: f64,
) -> Option<f64> {
    let end = rows.last()?.bbox[3];
    if v.iter()
        .any(|l| top < l.end && l.start < end && cols.iter().any(|&(a, b)| a < l.pos && l.pos < b))
    {
        return None;
    }
    let rails = v
        .iter()
        .filter(|l| cols[0].1 < l.pos && l.pos < cols[1].0)
        .map(|l| l.pos)
        .collect::<Vec<_>>();
    if rails.is_empty() || maximum(&rails) - minimum(&rails) > 0.25 * em {
        return None;
    }
    let x = median(rails);
    let leaves = &header.last()?.tokens;
    (leaves.len() >= 2 && leaves[0].bbox[2] < x && x < leaves[1].bbox[0]).then_some(x)
}
/// 整段横线框内拆成数值记录，首列保留跨行，最后一组延至裁剪框底边。
fn ruled(
    (rails, v): (&[Rule], &[Rule]),
    header: &[Row],
    rows: &[Row],
    slots: &[Slots],
    x: &[f64],
    h: f64,
    em: f64,
) -> Option<Vec<Spec>> {
    let top = rails[1].pos;
    let n = x.len() - 1;
    let mut specs = if header.len() == 1 {
        if body::slots(&header[0], x)?.len() != n {
            return None;
        }
        atomic(x, &[0., top])
    } else {
        paired(header, x, v, top, em)?
    };
    let mut bands = vec![0; rails.len() - 2];
    let mut band = 0;
    for row in rows {
        while band + 2 < rails.len() - 1 && row.bbox[1] > rails[band + 2].pos {
            band += 1
        }
        if row.bbox[3] >= rails[band + 2].pos {
            return None;
        }
        bands[band] += 1;
    }
    let mut start = header.len();
    let mut offset = 0;
    for (i, &len) in bands.iter().enumerate() {
        let (a, b) = (rails[i + 1].pos, rails[i + 2].pos);
        let data = stub(&slots[offset..offset + len], n, a, b, x[1], v, em)?;
        let finish = if i + 1 == bands.len() { h } else { b };
        let y = edges(&data, &[], a, finish)?;
        specs.push(Spec::new(start, 0, data.len(), 1, [0., a, x[1], finish]));
        append(&mut specs, x, &y, start, 1);
        start += data.len();
        offset += len
    }
    Some(specs)
}
/// 由横线的完整程度选择阶梯行组或带竖线的首列行组，统一检查全部字符归属。
pub(super) fn build(r: Region, t: &Text) -> Option<Candidate> {
    if t.rows.len() < 7 || r.page.drawing_lines.len() < 5 {
        return None;
    }
    let [w, h] = r.size();
    let em = t.median_glyph_height;
    let rules = r.rules();
    let mut rails = rules
        .iter()
        .copied()
        .filter(|l| !l.vertical)
        .collect::<Vec<_>>();
    rails.sort_by(|a, b| a.pos.total_cmp(&b.pos));
    let full = rails
        .iter()
        .enumerate()
        .filter_map(|(i, l)| (l.start <= em && l.end >= w - em).then_some(i))
        .collect::<HashSet<_>>();
    if full.len() < 4
        || ![0, 1, rails.len() - 1].iter().all(|i| full.contains(i))
        || rails[0].pos > 0.4 * em
        || h - rails.last()?.pos > 0.4 * em
    {
        return None;
    }
    let vertical = rules
        .into_iter()
        .filter(|l| l.vertical && 0.5 * em < l.pos && l.pos < w - 0.5 * em)
        .collect::<Vec<_>>();
    let partial = full.len() < rails.len();
    if partial && (rails.len() - full.len() < 2 || !vertical.is_empty())
        || !partial && vertical.is_empty()
    {
        return None;
    }
    let top = rails[1].pos;
    let n = t
        .rows
        .iter()
        .take(3)
        .filter(|row| row.bbox[3] <= top)
        .count();
    if n == 0 || n > if partial { 1 } else { 2 } {
        return None;
    }
    let (header, body) = t.rows.split_at(n);
    if top > body[0].bbox[1] {
        return None;
    }
    let cols = columns(body, em)?;
    let mut x = tracks(t, header.last()?, &cols, w, em)?;
    if !partial {
        x[1] = stub_track(header, body, &cols, &vertical, top, em)?
    }
    let slots = body
        .iter()
        .map(|r| body::slots(r, &x))
        .collect::<Option<Vec<_>>>()?;
    let (specs, ev) = if partial {
        (
            stepped(&rails, &full, &slots, &cols, &x, h, em)?,
            "stepped_body_row_groups",
        )
    } else {
        (
            ruled((&rails, &vertical), header, body, &slots, &x, h, em)?,
            "ruled_body_row_groups",
        )
    };
    grid::full(specs, t, ev, partial)
}
