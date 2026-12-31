//! 图像吸收正文检查。图内投影、物理源行和已有正文块必须分别核实。
use super::*;
use docvortex_common::content::text::split_lines;
type Owners<'a> = [(&'a Block<'a>, Box4)];
type Text = (Box4, String);
/// 去除文字投影的空白后，才能与 PDF 原始行比较。
fn key(s: &str) -> String {
    s.chars().filter(|&c| !ucd::is_space(c)).collect()
}
/// 区分带数字尾列的字段行和连续的自然语言行。
fn members(t: &str) -> (HashSet<String>, HashSet<String>) {
    let mut records = HashSet::new();
    let mut prose = HashSet::new();
    for line in split_lines(t) {
        let mut fields = re!(r"[ \t]{2,}|\t").split(line.trim_matches(ucd::is_space));
        let first = fields.next().unwrap_or_default();
        if let Some(last) = fields.last() {
            if first.chars().any(ucd::is_alpha) && last.chars().any(ucd::is_digit) {
                records.insert(key(line));
            }
        } else if line.chars().filter(|&c| ucd::is_alpha(c)).take(16).count() == 16 {
            prose.insert(key(line));
        }
    }
    (records, prose)
}
/// 先按列左缘聚类，再按行高、基线间距和可选分隔线拆分。
fn runs(mut rows: Vec<Text>, rules: Option<&[Box4]>) -> Vec<Vec<Text>> {
    rows.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if rules.is_some() {
        rows.dedup_by(|a, b| a.0 == b.0)
    }
    let mut columns = Vec::<Vec<Text>>::new();
    for row in rows {
        if columns.last().is_none_or(|c| {
            row.0[0] - c[0].0[0] > (if rules.is_some() { 1. } else { 1.2 }) * depth(row.0)
        }) {
            columns.push(vec![])
        }
        columns.last_mut().unwrap().push(row);
    }
    let mut result = vec![];
    for mut col in columns {
        col.sort_by(|a, b| a.0[1].total_cmp(&b.0[1]));
        let mut run = Vec::<Text>::new();
        for row in col {
            if let Some(&(a, _)) = run.last() {
                let b = row.0;
                let h = depth(a);
                let same = if let Some(segments) = rules {
                    (0.6 * h..=1.55 * h).contains(&depth(b))
                        && (0.65 * h..=1.9 * h).contains(&(b[1] - a[1]))
                        && !segments.iter().any(|&s| {
                            (a[1]..=b[1]).contains(&s[1])
                                && geo::axis_overlap(s, a, 0, false) >= 0.55 * width(a)
                        })
                } else {
                    (0.55 * h..=2.2 * h).contains(&(b[1] - a[1]))
                        && (0.65 * h..=1.6 * h).contains(&depth(b))
                };
                if !same {
                    result.push(std::mem::take(&mut run))
                }
            }
            run.push(row);
        }
        result.push(run);
    }
    result
}
/// 粗筛大图，跳过全页背景和显式结构底图。
pub(super) fn candidate(p: &Block) -> bool {
    p.k == "image"
        && p.upright()
        && geo::area(p.b) >= 0.1
        && width(p.b).min(depth(p.b)) < 0.9
        && p.get("_pdf_structure")["backdrop"] != true
}
/// 末行越过图边且后续小写行只能由图内投影承接时，判断句子被截断。
fn clipped(
    image: &Block,
    region: Box4,
    owners: &Owners,
    size: Size,
    reader: &dyn Evidence,
    projected: &HashSet<String>,
) -> Result<bool> {
    if image.trimmed().is_empty() {
        return Ok(false);
    }
    let ends = owners
        .iter()
        .filter_map(|(p, _)| {
            if p.k != "text" || p.child_of(image) {
                return None;
            }
            let last = geo::normalize(bounds(&p.get("lines").as_array()?.last()?["bbox"]), true)?;
            if !(0.12..0.95).contains(&geo::overlap(last, image.b, false)) {
                return None;
            }
            let t = p.trimmed();
            (t.chars().count() >= 16 && t.chars().next_back().is_some_and(ucd::is_alpha))
                .then(|| absolute(last, size))
        })
        .collect::<Vec<_>>();
    if ends.is_empty() {
        return Ok(false);
    }
    for line in reader.lines()? {
        let b = line.bbox.0;
        if line.rotation != 0. || !geo::nonempty(b) || geo::overlap(b, region, false) < 0.93 {
            continue;
        }
        if !ends.iter().any(|&a| {
            let h = depth(a);
            (-0.2 * h..=0.7 * h).contains(&(b[1] - a[3]))
                && (a[0] - b[0]).abs() <= 1.6 * h
                && (0.65 * h..=1.55 * h).contains(&depth(b))
        }) {
            continue;
        }
        let text = line_text(line);
        let t = text.trim_matches(ucd::is_space);
        if t.chars().count() >= 10
            && t.chars().next().is_some_and(ucd::is_lower)
            && t.split_whitespace().nth(1).is_some()
            && projected.contains(&key(t))
            && !owners
                .iter()
                .any(|&(_, q)| geo::overlap(b, q, false) >= 0.7)
        {
            return Ok(true);
        }
    }
    Ok(false)
}
/// 达到东亚文字长度或西文词数量门槛、没有被正文块承接的原始长行。
fn prose_rows(
    lines: &[Line],
    size: Size,
    region: Box4,
    owners: &Owners,
    projected: &HashSet<String>,
) -> Vec<Text> {
    let mut rows = vec![];
    for l in lines {
        let b = l.bbox.0;
        if l.rotation != 0.
            || !geo::nonempty(b)
            || width(b) < 0.3 * size[0]
            || owners
                .iter()
                .any(|&(_, q)| geo::overlap(b, q, false) >= 0.7)
        {
            continue;
        }
        let share = geo::overlap(b, region, false);
        if share < 0.5 {
            continue;
        }
        let text = line_text(l);
        let t = text.trim_matches(ucd::is_space);
        if share < 0.9 && !projected.contains(&key(t)) {
            continue;
        }
        if cjk(t) < 14
            && (t.chars().filter(|&c| ucd::is_alpha(c)).count() < 20
                || re!(r"[^\W\d_]+").find_iter(t).take(4).count() < 4)
        {
            continue;
        }
        rows.push((b, t.to_owned()))
    }
    rows
}
/// 只统计原判定范围内的中日韩统一表意文字。
fn cjk(t: &str) -> usize {
    t.chars()
        .filter(|c| ('\u{3400}'..='\u{9fff}').contains(c))
        .count()
}
/// 排除已声明的图内组分和带独立题注的完整图片，按原规则区分覆盖、截句和吞行。
pub(super) fn absorption(bs: &[Block], size: Size, reader: &dyn Evidence) -> Result<Option<Risk>> {
    let owners = bs
        .iter()
        .filter(|p| {
            p.valid
                && matches!(
                    p.k,
                    "text"
                        | "paragraph_title"
                        | "doc_title"
                        | "table"
                        | "caption"
                        | "code"
                        | "algorithm"
                        | "header"
                        | "footer"
                        | "footnote"
                        | "page_footnote"
                        | "list"
                )
        })
        .map(|p| (p, absolute(p.b, size)))
        .collect::<Vec<_>>();
    let mut best = None;
    for p in bs.iter().filter(|p| candidate(p)) {
        let region = absolute(p.b, size);
        let shares = owners
            .iter()
            .filter(|(q, _)| matches!(q.k, "paragraph_title" | "text") && !q.child_of(p))
            .map(|&(q, b)| (q, b, geo::overlap(b, region, false)))
            .collect::<Vec<_>>();
        let covered = shares
            .iter()
            .filter(|q| q.2 >= 0.45)
            .map(|q| q.0.text.as_ref())
            .collect::<Vec<_>>();
        if geo::area(p.b) >= 0.12 && covered.len() >= 3 {
            let t = covered.concat();
            if t.trim_matches(ucd::is_space).chars().count() >= 200 || cjk(&t) >= 80 {
                best = Some((
                    30,
                    format!(
                        "图框覆盖 {} 个独立正文块各至少 45%，区域 {}",
                        covered.len(),
                        p.original_box()
                    ),
                ))
            }
        }
        let projected = split_lines(&p.text).map(key).collect::<HashSet<_>>();
        if clipped(p, region, &owners, size, reader, &projected)? {
            return Ok(Some((
                35,
                format!(
                    "图框截断正文末句，紧邻的无归属续行与图内投影一致，区域 {}",
                    p.original_box()
                ),
            )));
        }
        let partial = shares.iter().any(|q| q.2 > 0.05 && q.2 < 0.95);
        if !p.trimmed().is_empty()
            && !partial
            && owners.iter().any(|&(q, b)| {
                q.k == "caption"
                    && (q.child_of(p)
                        || ((0.0..=1.6 * depth(b)).contains(&(b[1] - region[3]))
                            && region[0] - 1. <= b[0]
                            && b[2] <= region[2] + 1.))
            })
        {
            continue;
        }
        if members(&p.text).0.len() >= 4 {
            continue;
        }
        if p.trimmed().is_empty()
            && shares.iter().any(|q| q.2 >= 0.95)
            && !shares.iter().any(|q| (0.05..0.95).contains(&q.2))
        {
            continue;
        }
        for run in runs(
            prose_rows(reader.lines()?, size, region, &owners, &projected),
            None,
        ) {
            let n = run.len();
            if n < 2 {
                continue;
            }
            let t = run.iter().map(|v| v.1.as_str()).collect::<String>();
            if n >= 3 && (key(&t).chars().count() >= 110 || cjk(&t) >= 50) {
                return Ok(Some((
                    35,
                    format!(
                        "图框吞入同栏连续 {n} 行无正文块承接的文字，区域 {}",
                        p.original_box()
                    ),
                )));
            }
            let a = run[0].0;
            let b = run[n - 1].0;
            if shares.iter().any(|&(_, r, f)| {
                f > 0.05
                    && f < 0.95
                    && (r[3] - a[1]).abs().min((b[3] - r[1]).abs()) <= 2. * depth(a)
                    && (r[0] - a[0]).abs() <= 0.04 * size[0]
            }) {
                return Ok(Some((
                    35,
                    format!(
                        "正文在图边中断，紧邻的 {n} 行留在图框内，区域 {}",
                        p.original_box()
                    ),
                )));
            }
        }
    }
    Ok(best)
}

struct Band {
    left: f64,
    right: f64,
    heights: Vec<f64>,
}
/// 大图内部相同左右端点的短横线至少出现四层，才作为局部表格证据。
fn bands(b: Box4, horizontal: &[Box4]) -> Vec<Band> {
    let w = width(b);
    let d = 0.005 * w;
    let mut groups = indexmap::IndexMap::new();
    for &s in horizontal {
        let [x, y, r, t] = s;
        if !(b[0] - d <= x
            && x < r
            && r <= b[2] + d
            && b[1] <= y
            && y <= t
            && t <= b[3]
            && (0.15 * w..=0.6 * w).contains(&(r - x))
            && (x - b[0]).max(b[2] - r) >= 0.25 * w)
        {
            continue;
        }
        let id = [x, r].map(|v| (v / d).round_ties_even() as i64);
        let band = groups.entry(id).or_insert_with(|| Band {
            left: x,
            right: r,
            heights: vec![],
        });
        band.left = band.left.min(x);
        band.right = band.right.max(r);
        band.heights.push(mid(s));
    }
    groups
        .into_values()
        .filter_map(|mut b| {
            b.heights.sort_by(f64::total_cmp);
            b.heights.dedup();
            (b.heights.len() >= 4).then_some(b)
        })
        .collect()
}
/// 根据对应横线和唯一字段值识别独立表区，空白距离较大的表段不合并。
fn tables(rows: &[(Box4, &str)], bands: &[Band]) -> Vec<(Box4, usize)> {
    let mut tables = vec![];
    for b in bands {
        let mut mapped = BTreeMap::new();
        for &(r, s) in rows {
            let y = mid(r);
            let i = b.heights.partition_point(|&v| v < y);
            if b.left - 2. <= r[0]
                && r[2] <= b.right + 2.
                && width(r) >= 0.45 * (b.right - b.left)
                && b.heights.get(i).is_some_and(|v| v - y <= 1.8 * depth(r))
            {
                mapped.insert(i, (r, s));
            }
        }
        let mapped = mapped.into_values().collect::<Vec<_>>();
        for run in mapped.chunk_by(|p, q| q.0[1] - p.0[3] <= 2.5 * depth(q.0)) {
            if run.iter().map(|v| v.1).collect::<HashSet<_>>().len() >= 4 {
                tables.push((
                    [b.left, run[0].0[1], b.right, run.last().unwrap().0[3]],
                    run.len(),
                ))
            }
        }
    }
    tables
}
/// 表旁正文需要三条同带连续行；表外的两栏正文则分别需要四行。
fn independent(runs: &[Vec<Text>], table: Box4, gutter: f64) -> Option<(&'static str, Box4)> {
    let mut other = Vec::<(Box4, f64)>::new();
    for run in runs.iter().filter(|v| v.len() >= 3) {
        let b = union(run.iter().map(|v| v.0))?;
        if b[2] <= table[0] - gutter || b[0] >= table[2] + gutter {
            let same = run
                .iter()
                .map(|v| v.0)
                .filter(|&r| (table[1]..=table[3]).contains(&mid(r)));
            if same.clone().count() >= 3 {
                return Some(("旁侧连续正文", union(same)?));
            }
        }
        if run.len() >= 4 && (b[3] < table[1] || b[1] > table[3]) {
            let h = depth(run[0].0);
            for &(a, t) in &other {
                if gap(b, a) >= h.max(t) && y_overlap(a, b) >= 0.55 {
                    return Some(("另外两栏连续正文", geo::union_pair(a, b)));
                }
            }
            other.push((b, h));
        }
    }
    None
}
/// 未被现有容器和输出正文解释的源行，仅在横线和图内投影同时有充分证据后才读取。
fn visible(bs: &[Block], lines: &[Line], size: Size) -> Vec<Text> {
    let owners = bs
        .iter()
        .filter(|p| {
            p.valid
                && matches!(
                    p.k,
                    "text"
                        | "paragraph_title"
                        | "doc_title"
                        | "table"
                        | "code"
                        | "algorithm"
                        | "caption"
                        | "header"
                        | "footer"
                )
        })
        .map(|p| absolute(p.b, size))
        .collect::<Vec<_>>();
    lines
        .iter()
        .filter_map(|l| {
            let b = l.bbox.0;
            (l.rotation == 0.
                && geo::nonempty(b)
                && !owners.iter().any(|&a| geo::overlap(b, a, false) >= 0.8))
            .then(|| (b, key(&line_text(l))))
        })
        .collect()
}
/// 真实源行必须分别匹配图内表记录和连续文字，才判定大图同时吞入表格与正文。
pub(super) fn absorbed(
    bs: &[Block],
    size: Size,
    horizontal: &[Box4],
    reader: &dyn Evidence,
) -> Result<Option<String>> {
    let source = reader;
    if !reader.has_lines() || horizontal.len() < 4 {
        return Ok(None);
    };
    let mut lines = None;
    for p in bs
        .iter()
        .filter(|p| p.upright() && p.k == "image" && width(p.b) >= 0.5 && depth(p.b) >= 0.22)
    {
        let t = p.plain();
        if !t.contains('\n') {
            continue;
        }
        let (records, prose) = members(&t);
        if records.len() < 4 || prose.len() < 3 {
            continue;
        }
        let image = absolute(p.b, size);
        let bands = bands(image, horizontal);
        if bands.is_empty() {
            continue;
        }
        if lines.is_none() {
            lines = Some(visible(bs, source.lines()?, size));
        }
        let mut paragraphs = vec![];
        let mut rows = vec![];
        for (b, k) in lines.as_ref().unwrap() {
            if geo::overlap(*b, image, false) < 0.95 {
                continue;
            }
            if records.contains(k) {
                rows.push((*b, k.as_str()))
            }
            if prose.contains(k) {
                paragraphs.push((*b, String::new()))
            }
        }
        let runs = runs(paragraphs, Some(horizontal));
        for (table, n) in tables(&rows, &bands) {
            if let Some((kind, region)) = independent(&runs, table, 0.04 * width(image)) {
                return Ok(Some(format!(
                    "大图独占 {n} 行带横线的字段表及{kind}；表区 {} pt，正文区 {} pt",
                    rounded(table),
                    rounded(region)
                )));
            }
        }
    }
    Ok(None)
}
