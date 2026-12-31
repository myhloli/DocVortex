//! 在普通投影排序前，依据题名、编号和实际对齐构造不可分割的面板组。
use super::*;
/// 读取各文字系统的十进制编号，溢出时保留原排列。
fn number(s: &str) -> Option<u64> {
    s.chars().try_fold(0u64, |n, c| {
        n.checked_mul(10)?
            .checked_add(ucd::decimal_value(c)? as u64)
    })
}
/// 仅当所有上置题名按行连续编号且无正文穿插时，才将图组从列优先改为行优先。
pub(super) fn numbered(page: &Body, regions: &mut Groups) {
    let bs = page.bs;
    let mut panels = regions
        .iter()
        .enumerate()
        .filter_map(|(k, v)| {
            let mut caps = v.iter().filter(|&&i| bs[i].kind() == "caption");
            let mut images = v.iter().filter(|&&i| bs[i].kind() == "image");
            let (p, q) = (&bs[*caps.next()?], &bs[*images.next()?]);
            if caps.next().is_some() || images.next().is_some() || p.bbox()[1] > q.bbox()[1] {
                return None;
            }
            let m =
                re!(r"(?i)^\s*(?:图|Figure\s*|Fig\.?\s*)(\d+)(?:\s|[:：.])").captures(p.text())?;
            Some((k, p.bbox(), number(&m[1])?))
        })
        .collect::<Vec<_>>();
    if panels.len() < 4 {
        return;
    }
    let em = median(panels.iter().map(|v| depth(v.1)).collect());
    if em <= 0. {
        return;
    }
    panels.sort_by(|a, b| yx(a.1, b.1));
    let mut rows = Vec::<Vec<(usize, Box4, u64)>>::new();
    for p in panels {
        if let Some(row) = rows.last_mut()
            && (p.1[1] - row[0].1[1]).abs() <= 0.75 * em
        {
            row.push(p)
        } else {
            rows.push(vec![p])
        }
    }
    if rows.len() < 2
        || !(2..=3).contains(&rows[0].len())
        || rows.iter().any(|r| r.len() != rows[0].len())
    {
        return;
    }
    for r in &mut rows {
        r.sort_by(|a, b| a.1[0].total_cmp(&b.1[0]))
    }
    let start = rows[0][0].2;
    if rows.iter().flatten().enumerate().any(|(k, &(_, b, n))| {
        start.checked_add(k as u64) != Some(n)
            || (b[0] - rows[0][k % rows[0].len()].1[0]).abs() > 0.75 * em
    }) {
        return;
    }
    let selected = rows.iter().flatten().map(|p| p.0).collect::<BTreeSet<_>>();
    let members = selected
        .iter()
        .flat_map(|&k| regions[k].iter().copied())
        .collect::<BTreeSet<_>>();
    let b = union(members.iter().map(|&i| bs[i].bbox())).unwrap();
    if page.ids.iter().copied().any(|i| {
        !members.contains(&i)
            && matches!(
                bs[i].kind(),
                "text" | "paragraph_title" | "doc_title" | "table" | "equation" | "code"
            )
            && [0, 1]
                .iter()
                .all(|&axis| geo::axis_overlap(bs[i].bbox(), b, axis, true) >= 0.1)
    }) {
        return;
    }
    let ordered = rows
        .into_iter()
        .map(|r| {
            r.into_iter()
                .flat_map(|p| regions[p.0].iter().copied())
                .collect::<Vec<_>>()
        })
        .collect::<Groups>();
    let mut j = 0;
    regions.retain(|_| {
        j += 1;
        !selected.contains(&(j - 1))
    });
    regions.extend(ordered);
}
/// 每列的内容要和标题左端一致且不伸入下一栏，允许紧邻的上方副标题。
fn column(page: &Body, band: &[usize], j: usize, em: f64) -> Option<Vec<usize>> {
    let bs = page.bs;
    let title = band[j];
    let a = bs[title].bbox();
    let right = band
        .get(j + 1)
        .map_or(f64::INFINITY, |&i| bs[i].bbox()[0] - em);
    let mut out = vec![];
    let mut body = vec![];
    for i in page.available() {
        let q = &bs[i];
        let b = q.bbox();
        if i == title || q.angle() != 0 || (b[0] - a[0]).abs() > 0.35 * em || b[2] > right {
            continue;
        }
        if matches!(q.kind(), "text" | "image") && b[1] >= a[3] {
            body.push(i)
        } else if q.kind() == "paragraph_title" && (0.0..=2. * em).contains(&(a[1] - b[3])) {
            out.push(i)
        }
    }
    body.sort_by(|&i, &j| bs[i].bbox()[1].total_cmp(&bs[j].bbox()[1]));
    if !(0.5 * em..=3. * em).contains(&(bs[*body.first()?].bbox()[1] - a[3])) {
        return None;
    }
    out.push(title);
    let mut bottom = a[3];
    for i in body {
        let b = bs[i].bbox();
        if b[1] - bottom > 3. * em {
            break;
        }
        bottom = b[3];
        out.push(i);
    }
    Some(out)
}
/// 匹配同一标题带的至少三个并列栏目，并检查完整矩形内没有其他文档元素。
pub(super) fn headings(page: &Body) -> Groups {
    let bs = page.bs;
    let mut titles = page
        .available()
        .filter(|&i| bs[i].kind() == "paragraph_title" && bs[i].angle() == 0)
        .collect::<Vec<_>>();
    titles.sort_by(|&i, &j| bs[i].bbox()[1].total_cmp(&bs[j].bbox()[1]));
    let mut bands = Groups::new();
    for i in titles {
        let b = bs[i].bbox();
        if let Some(row) = bands.last_mut()
            && (b[1] - bs[row[0]].bbox()[1]).abs() <= 0.5 * depth(b)
        {
            row.push(i)
        } else {
            bands.push(vec![i])
        }
    }
    let mut output = vec![];
    for mut band in bands.into_iter().filter(|b| b.len() >= 3) {
        band.sort_by(|&i, &j| bs[i].bbox()[0].total_cmp(&bs[j].bbox()[0]));
        let em = median(band.iter().map(|&i| depth(bs[i].bbox())).collect());
        let fonts = bs[band[0]].array("_font_signatures");
        if em <= 0.
            || fonts.is_empty()
            || band.iter().any(|&i| {
                !(0.9 * em..=1.1 * em).contains(&depth(bs[i].bbox()))
                    || bs[i].array("_font_signatures") != fonts
            })
            || band
                .windows(2)
                .any(|w| bs[w[1]].bbox()[0] - bs[w[0]].bbox()[2] < 2. * em)
        {
            continue;
        }
        let Some(groups) = (0..band.len())
            .map(|j| column(page, &band, j, em))
            .collect::<Option<Groups>>()
        else {
            continue;
        };
        let selected = groups.iter().flatten().copied().collect::<BTreeSet<_>>();
        let b = union(selected.iter().map(|&i| bs[i].bbox())).unwrap();
        if page.ids.iter().any(|&i| {
            !selected.contains(&i)
                && !matches!(bs[i].kind(), "header" | "footer" | "page_number")
                && geo::overlap(b, bs[i].bbox(), true) > 0.
        }) {
            continue;
        }
        output.extend(groups);
    }
    output
}
/// 只有存在相邻两级数字条目和至少三个连续字母步骤时才约束子项次序。
pub(super) fn steps(page: &Body) -> Groups {
    let bs = page.bs;
    let items = page
        .available()
        .filter(|&i| bs[i].kind() == "text" && bs[i].angle() == 0)
        .collect::<Vec<_>>();
    let txt = |i: usize| bs[i].text().trim_matches(ucd::is_space);
    let mut children = items
        .iter()
        .copied()
        .filter(|&i| re!(r"^[a-z][.)]\s").is_match(txt(i)))
        .collect::<Vec<_>>();
    children.sort_by(|&i, &j| yx(bs[i].bbox(), bs[j].bbox()));
    let mut output = vec![];
    for &i in children.iter().filter(|&&i| txt(i).starts_with('a')) {
        let a = bs[i].bbox();
        let h = depth(a);
        let mut run = vec![i];
        for &j in &children {
            let prev = *run.last().unwrap();
            let p = bs[prev].bbox();
            let b = bs[j].bbox();
            if b[1] <= p[1] {
                continue;
            }
            if txt(j).as_bytes()[0] != txt(prev).as_bytes()[0] + 1
                || (b[0] - a[0]).abs() > 0.3 * h
                || !(-0.15 * h..=h).contains(&(b[1] - p[3]))
            {
                break;
            }
            run.push(j);
        }
        if run.len() < 3 {
            continue;
        }
        let mut parents = items.iter().copied().filter_map(|j| {
            let b = bs[j].bbox();
            if !(0.5 * h..=4. * h).contains(&(a[0] - b[0]))
                || !(-0.2 * h..=1.5 * h).contains(&(a[1] - b[3]))
            {
                return None;
            }
            let n = number(&re!(r"^(\d+)[.)]\s").captures(txt(j))?[1])?;
            Some((j, n.checked_add(1)?.to_string()))
        });
        let Some((j, next)) = parents.next() else {
            continue;
        };
        if parents.next().is_some() {
            continue;
        }
        let (x, y) = (bs[j].bbox()[0], bs[*run.last().unwrap()].bbox()[3]);
        let count = items
            .iter()
            .copied()
            .filter(|&k| {
                let b = bs[k].bbox();
                txt(k)
                    .strip_prefix(&next)
                    .is_some_and(|s| re!(r"^[.)]\s").is_match(s))
                    && (b[0] - x).abs() <= 0.3 * h
                    && (-0.2 * h..=2. * h).contains(&(b[1] - y))
            })
            .count();
        if count == 1 {
            run.insert(0, j);
            output.push(run)
        }
    }
    output
}
/// 卡片先依靠标签相交确定行，再根据卡片间水平空隙划分相邻组。
pub(super) fn cards(page: &Body) -> Groups {
    let bs = page.bs;
    let label = |i: usize| assembly::bounds(&bs[i].value["_raster_card_label_bbox"]);
    let mut items = page
        .available()
        .filter_map(|i| label(i).map(|b| (i, b)))
        .collect::<Vec<_>>();
    items.sort_by(|a, b| a.1[1].total_cmp(&b.1[1]));
    let mut rows = Groups::new();
    for (i, b) in items {
        if let Some(row) = rows.last_mut()
            && geo::axis_overlap(b, label(row[0]).unwrap(), 1, true) >= 0.5
        {
            row.push(i)
        } else {
            rows.push(vec![i])
        }
    }
    let mut output = vec![];
    for mut row in rows {
        row.sort_by(|&i, &j| bs[i].bbox()[0].total_cmp(&bs[j].bbox()[0]));
        for group in row.chunk_by(|&i, &j| {
            let (a, b) = (bs[i].bbox(), bs[j].bbox());
            let w = width(a).min(width(b));
            (-0.05 * w..=0.5 * w).contains(&(b[0] - a[2]))
        }) {
            if group.len() >= 2 {
                output.push(group.to_vec())
            }
        }
    }
    output
}
