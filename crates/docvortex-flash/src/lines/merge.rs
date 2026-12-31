//! 按照同基线、跨行内联片段、再检查同基线的顺序恢复可读文字。
use super::*;
use docvortex_core::spatial::IntervalIndex;
use indexmap::IndexMap;
/// 判断两框是否存在正面积交集。
pub(crate) fn intersects(a: Box4, b: Box4) -> bool {
    geo::nonempty(geo::intersection(a, b))
}
/// 用两行中心间的窄矩形检测表格对文字连续性的阻断。
pub(crate) fn crosses(a: Box4, b: Box4, tables: &[Box4]) -> bool {
    if tables.is_empty() {
        return false;
    }
    let ([x, y], [u, v]) = (geo::center(a), geo::center(b));
    let link = [
        x.min(u) - 0.1,
        y.min(v) - 0.1,
        x.max(u) + 0.1,
        y.max(v) + 0.1,
    ];
    tables.iter().any(|&t| intersects(link, t))
}
/// 图题起始行不得吞并左侧独立文字。
fn caption(rows: &[Row]) -> bool {
    rows.iter().any(|s| {
        s.line.caption_start
            && rows.iter().any(|r| {
                let b = s.line.bbox;
                let h = s.line.height(b);
                s.i != r.i && r.line.bbox[2] <= b[0] + 0.5 * h && r.line.bbox[0] < b[0] - h
            })
    })
}
/// 定位连通分量的首节点，并在查找过程中缩短父链。
pub(crate) fn find(parents: &mut [usize], mut i: usize) -> usize {
    while parents[i] != i {
        parents[i] = parents[parents[i]];
        i = parents[i]
    }
    i
}
/// 候选区间覆盖修复后局部文字和原始坐标，不漏掉基线接近而上下错开的片段。
fn extent(r: Row, baseline: bool) -> Option<(f64, f64)> {
    if !geo::nonempty(r.b) {
        return None;
    }
    if !baseline {
        return Some((r.b[1], r.b[3]));
    }
    let mut lo = r.b[1].min(r.b[3] - 0.25 * r.h);
    let mut hi = r.b[3] + 0.25 * r.h;
    if r.line.angle == 0
        && let Some(b) = r.line.source_bbox
    {
        if !geo::nonempty(b) {
            return None;
        }
        let d = 0.25 * (b[3] - b[1]);
        lo = lo.min(b[1]).min(b[3] - d);
        hi = hi.max(b[3] + d);
    }
    Some((lo, hi))
}
/// 用兼容组和纵向区间索引减少远距遍历，按原始首次出现顺序收集分量。
pub(crate) fn components<'a>(
    rows: &[Row<'a>],
    baseline: bool,
    connect: impl Fn(Row, Row) -> bool,
) -> Vec<Vec<Row<'a>>> {
    let mut parents = (0..rows.len()).collect::<Vec<_>>();
    let mut ids = HashMap::new();
    let labels = rows
        .iter()
        .map(|r| {
            let x = r.line;
            let id = ids.len();
            *ids.entry((
                x.angle,
                x.formula_candidate_only,
                x.semantic_type.as_deref(),
            ))
            .or_insert(id)
        })
        .collect::<Vec<_>>();
    let index = rows
        .iter()
        .map(|&r| extent(r, baseline))
        .collect::<Option<Vec<_>>>()
        .and_then(|bounds| IntervalIndex::new(bounds, labels.clone()));
    for (i, &a) in rows.iter().enumerate() {
        let hits = match &index {
            Some(idx) => idx.query(i),
            None => (i + 1..rows.len())
                .filter(|&j| labels[i] == labels[j])
                .collect(),
        };
        for j in hits {
            if connect(a, rows[j]) {
                let first = find(&mut parents, i);
                let second = find(&mut parents, j);
                parents[second] = first
            }
        }
    }
    let mut groups = IndexMap::<_, Vec<_>>::new();
    for (i, &r) in rows.iter().enumerate() {
        groups.entry(find(&mut parents, i)).or_default().push(r)
    }
    groups.into_values().collect()
}
/// 两片段按视觉左右顺序的有符号空隙。
fn gap(a: Box4, b: Box4) -> f64 {
    if a[0] <= b[0] {
        b[0] - a[2]
    } else {
        a[0] - b[2]
    }
}
/// 较短文字框高度不足十分之一点时避免比例膨胀。
fn overlap(a: Box4, b: Box4) -> f64 {
    geo::axis_overlap(a, b, 1, false) / (a[3] - a[1]).min(b[3] - b[1]).max(0.1)
}
/// 主导字号可比，且纵向交叠或底边对齐的相邻行片段。
pub(crate) fn aligned(a: Box4, ha: f64, b: Box4, hb: f64, maximum: Option<f64>) -> bool {
    let h = ha.max(hb);
    let s = ha.min(hb);
    s > 0.
        && h / s <= 1.35
        && (overlap(a, b) >= 0.7 || (a[3] - b[3]).abs() <= 0.25 * h)
        && (-0.25 * h..=maximum.unwrap_or((0.75 * h).max(3.))).contains(&gap(a, b))
}
/// 获取原始提取记录中的连续编号，保留去重以前的所有来源。
pub(crate) fn source_indices(c: &Char) -> &[usize] {
    if c.source_indices.is_empty() {
        std::slice::from_ref(&c.char_idx)
    } else {
        &c.source_indices
    }
}
/// 原始基线一致且 PDF 字符源编号连续时可跨字体合并。
fn consecutive(l: &Item, r: &Item) -> bool {
    if l.angle != 0 || r.angle != 0 || l.preserve_split_boundary || r.preserve_split_boundary {
        return false;
    }
    let (Some(a), Some(b), Some(x), Some(y)) =
        (l.source_bbox, r.source_bbox, l.baseline, r.baseline)
    else {
        return false;
    };
    let (ha, hb) = (a[3] - a[1], b[3] - b[1]);
    if (x - y).abs() > 0.25 * ha.min(hb) || !aligned(a, ha, b, hb, None) {
        return false;
    }
    let (l, r) = if l.bbox[0] <= r.bbox[0] {
        (l, r)
    } else {
        (r, l)
    };
    let end = l.chars.iter().flat_map(source_indices).max();
    let start = r.chars.iter().flat_map(source_indices).min();
    end.zip(start)
        .is_some_and(|(x, y)| (1..=2).contains(&y.saturating_sub(*x)))
}
/// 同一视觉行已主动拆分的两段禁止二次粘合，字体不充分时只连接紧贴行。
fn same(a: Row, b: Row, tables: &[Box4]) -> bool {
    let (l, r) = (a.line, b.line);
    if l.visual_row_id == r.visual_row_id && (l.split_from_row || r.split_from_row)
        || caption(&[a, b])
    {
        return false;
    }
    let font = l.font_signature.is_some()
        && l.font_signature == r.font_signature
        && l.font_coverage >= 0.75
        && r.font_coverage >= 0.75;
    let h = a.h.max(b.h);
    (consecutive(l, r)
        || font && aligned(a.b, a.h, b.b, b.h, None)
        || overlap(a.b, b.b) >= 0.7
            && (geo::center(a.b)[1] - geo::center(b.b)[1]).abs() <= 0.5 * h
            && (-0.15 * h..=0.75).contains(&gap(a.b, b.b)))
        && !crosses(l.bbox, r.bbox, tables)
}
/// 仅保留一致的结构归属，边缘字体按实际左右两端确定。
pub(crate) fn inherit(merged: &mut Item, m: &[&Item]) {
    let Some(&first) = m.first() else { return };
    if m.iter().any(|l| !l.layout_glyph_ranges.is_empty()) {
        merged.layout_glyph_ranges = combined(vec![], m.iter().copied());
    }
    let mut order = m.to_vec();
    order.sort_by(|l, r| l.bbox[0].total_cmp(&r.bbox[0]));
    merged.edge_fonts = (
        order[0].edge_fonts.0.clone(),
        order.last().unwrap().edge_fonts.1.clone(),
    );
    static LABEL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:[A-Za-z]|\d{1,2})[.)]$").unwrap());
    if order.len() == 2
        && LABEL.is_match(order[0].text.trim_matches(ucd::is_space))
        && order[0].font_signature == order[1].font_signature
    {
        merged.native_title_label_left = order[1].native_title_label_left;
    }
    if m.iter().all(|l| l.paragraph_group == first.paragraph_group) {
        merged.paragraph_group = first.paragraph_group
    }
    if first.title_band_id.is_some() && m.iter().all(|l| l.title_band_id == first.title_band_id) {
        merged.title_band_id = first.title_band_id;
        merged.structural_title = m.iter().all(|l| l.structural_title);
        merged.explicit_section_title = m.iter().all(|l| l.explicit_section_title);
    }
    merged.title_suppressed = m.iter().all(|l| l.title_suppressed);
}
/// 聚合来源、墨迹和语义，保留起始强调宽度和末行句末状态。
pub(crate) fn assemble(text: String, m: &[&Item]) -> Item {
    let first = m[0];
    let mut out = Item::new(
        text,
        m.iter().map(|l| l.bbox).reduce(geo::union_pair).unwrap(),
        first.angle,
        m.iter().map(|l| l.source_index).min().unwrap(),
        m.iter().flat_map(|l| l.chars.iter().cloned()).collect(),
    );
    out.source_bbox = m
        .iter()
        .map(|l| l.source_bbox.unwrap_or(l.bbox))
        .reduce(geo::union_pair);
    out.ink_bbox = m.iter().filter_map(|l| l.ink_bbox).reduce(geo::union_pair);
    out.leading_emphasis_width = first.leading_emphasis_width;
    out.leading_typography_width = first.leading_typography_width;
    out.paragraph_terminal = m.last().unwrap().paragraph_terminal;
    out.caption_start = m.iter().any(|l| l.caption_start);
    out.native_math_words = m
        .iter()
        .flat_map(|l| l.native_math_words.iter().cloned())
        .collect();
    out.paragraph_formula_context = m.iter().any(|l| l.paragraph_formula_context);
    out.split_from_row = m.iter().any(|l| l.split_from_row);
    out.preserve_split_boundary = m.iter().any(|l| l.preserve_split_boundary);
    out.semantic_type = first.semantic_type.clone();
    out.restored_inline_cluster = m.iter().any(|l| l.restored_inline_cluster);
    out.compact_formula_cluster = m.iter().any(|l| l.compact_formula_cluster);
    out.formula_candidate_only = m.iter().all(|l| l.formula_candidate_only);
    out.style_scale_repaired = m.iter().any(|l| l.style_scale_repaired);
    out.inline_math_regions = m
        .iter()
        .flat_map(|l| l.inline_math_regions.iter().copied())
        .collect();
    inherit(&mut out, m);
    out
}
/// 项目符号后的正文决定没有字形成员的合并行的字体。
fn bullet<'a>(m: &[&'a Item]) -> Option<&'a Item> {
    let first = m[0];
    if !matches!(first.text.trim_matches(ucd::is_space), "•" | "●" | "▪")
        || first.bbox[2] - first.bbox[0] > first.height(first.bbox)
    {
        return None;
    }
    let &body = m[1..]
        .iter()
        .rev()
        .max_by_key(|l| l.text.trim_matches(ucd::is_space).chars().count())?;
    static WORD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[A-Za-z]{2,}|[\x{3400}-\x{9fff}]").unwrap());
    (WORD.find_iter(&body.text).take(2).count() >= 2).then_some(body)
}
/// 对缺失值维持缺失，以免把字体粗细和宽度的零误作观测值。
fn measure(values: impl Iterator<Item = f64>) -> Option<f64> {
    let xs = values.collect::<Vec<_>>();
    (!xs.is_empty()).then(|| median(xs))
}
/// 对同基线分量按视觉间隔插入空格，合并后按所有原始字形重新测量。
pub(crate) fn join(rows: &[Row], size: Size) -> Result<Item> {
    let m = rows.iter().map(|r| r.line).collect::<Vec<_>>();
    let mut text = m[0].text.trim_matches(ucd::is_space).to_owned();
    let widths = m
        .iter()
        .map(|l| {
            if l.median_glyph_width.is_none() && !l.chars.is_empty() {
                Ok(l.measure(size)?.0.1)
            } else {
                Ok(l.median_glyph_width)
            }
        })
        .collect::<Result<Vec<_>>>()?;
    for i in 1..m.len() {
        let w = measure(widths[i - 1..=i].iter().copied().flatten()).unwrap_or(1.);
        if rows[i].b[0] - rows[i - 1].b[2] > (0.25 * w).max(0.5) {
            text.push(' ')
        }
        text.push_str(m[i].text.trim_matches(ucd::is_space))
    }
    let mut out = assemble(text.trim_matches(ucd::is_space).to_owned(), &m);
    out.baseline = measure(m.iter().filter_map(|l| l.baseline));
    out.visual_row_id = m.iter().filter_map(|l| l.visual_row_id).min();
    out.run_index = m.iter().map(|l| l.run_index).min().unwrap();
    out.em_height = median(
        m.iter()
            .map(|l| {
                if l.em_height != 0. {
                    l.em_height
                } else {
                    l.effective_height
                }
            })
            .collect(),
    );
    if out.chars.is_empty() {
        let body = bullet(&m);
        out.effective_height = median(m.iter().map(|l| l.effective_height).collect());
        out.font_signature = body.unwrap_or(m[0]).font_signature.clone();
        out.font_coverage = body.map_or_else(
            || m.iter().map(|l| l.font_coverage).reduce(f64::min).unwrap(),
            |l| l.font_coverage,
        );
        out.dominant_font_weight = measure(m.iter().filter_map(|l| l.dominant_font_weight));
        out.median_glyph_width = measure(widths.into_iter().flatten());
    } else {
        out.fill(size)?
    }
    Ok(out)
}
/// 对全部方向的合并结果按转正视觉顺序稳定排序。
pub(crate) fn sort(lines: &mut [Item], size: Size) {
    lines.sort_by(|a, b| {
        a.angle
            .cmp(&b.angle)
            .then_with(|| Row::at(0, a, size).cmp(&Row::at(0, b, size)))
    })
}
/// 同基线先依次决定分量，再移动未合并的原行，避免复制长页的所有字形。
pub(crate) fn baseline(lines: Vec<Item>, size: Size, tables: &[Box4]) -> Result<Vec<Item>> {
    if lines.len() < 2 {
        return Ok(lines);
    }
    joined(lines, size, |rows| {
        components(rows, true, |a, b| same(a, b, tables))
    })
}
/// 移出单成员行，只有发生合并时才分配字形副本；合并顺序不受查询索引影响。
fn joined(
    lines: Vec<Item>,
    size: Size,
    groups: impl for<'a> FnOnce(&[Row<'a>]) -> Vec<Vec<Row<'a>>>,
) -> Result<Vec<Item>> {
    let rows = lines
        .iter()
        .enumerate()
        .map(|(i, l)| Row::at(i, l, size))
        .collect::<Vec<_>>();
    let groups = groups(&rows);
    let mut picked = Vec::with_capacity(groups.len());
    for mut group in groups {
        let i = group[0].i;
        let next = if group.len() == 1 {
            None
        } else {
            group.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]).then_with(|| a.cmp(b)));
            Some(join(&group, size)?)
        };
        picked.push((i, next))
    }
    let mut slots = lines.into_iter().map(Some).collect::<Vec<_>>();
    let mut out = picked
        .into_iter()
        .map(|(i, v)| v.unwrap_or_else(|| slots[i].take().unwrap()))
        .collect::<Vec<_>>();
    sort(&mut out, size);
    Ok(out)
}
/// 同栏内存在纵向交叠且没有表格或修复后跨栏冲突的两段可以进入同一候选簇。
fn connected(a: Row, b: Row, h: f64, tables: &[Box4], width: f64) -> bool {
    let (l, r) = (a.line, b.line);
    if geo::axis_overlap(a.b, b.b, 1, true) < 0.55 || crosses(l.bbox, r.bbox, tables) {
        return false;
    }
    if l.style_scale_repaired || r.style_scale_repaired {
        let (x, y) = (l.source_bbox.unwrap_or(a.b), r.source_bbox.unwrap_or(b.b));
        let (x, y) = if x[0] <= y[0] { (x, y) } else { (y, x) };
        if x[2] <= 0.5 * width && y[0] >= 0.5 * width && y[0] - x[2] >= 0.02 * width {
            return false;
        }
    }
    if l.visual_row_id == r.visual_row_id && (l.split_from_row || r.split_from_row) {
        gap(a.b, b.b) <= 3. * h
    } else {
        gap(a.b, b.b) <= 1.5 * a.h.max(b.h)
    }
}
/// 仅当双行正文恰有分属两来源的一对脚标时，允许去掉两段之间的空格。
pub(crate) fn paired(rows: &[Row], h: f64) -> Result<bool> {
    if rows.len() != 2
        || rows.iter().any(|r| {
            r.line.angle != 0
                || r.line.preserve_split_boundary
                || r.line.semantic_type.as_ref().is_some_and(|s| !s.is_empty())
        })
    {
        return Ok(false);
    }
    let host = if rows[0].width() >= rows[1].width() {
        rows[0]
    } else {
        rows[1]
    };
    static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b[A-Za-z]{2,}\b").unwrap());
    if host.width() < 4. * h
        || host
            .line
            .text
            .chars()
            .filter(|c| ('\u{3400}'..='\u{9fff}').contains(c))
            .take(2)
            .count()
            < 2
            && WORD.find_iter(&host.line.text).take(2).count() < 2
    {
        return Ok(false);
    }
    let mut owned = rows
        .iter()
        .flat_map(|r| r.line.chars.iter().map(move |c| (c, r.line.source_index)))
        .collect::<Vec<_>>();
    if owned.is_empty() {
        return Ok(false);
    }
    owned.sort_by_key(|(c, _)| c.char_idx);
    let g = PdfPageTextGeometry::from_chars(owned.iter().map(|(c, _)| (*c).clone()).collect());
    let roles = classify_char_script_roles(&g.chars, &g, &HashSet::new())?;
    let paired = scripts::paired(&g.chars, &roles, &g);
    Ok(paired.len() == 2
        && paired
            .keys()
            .map(|&i| owned[i].1)
            .collect::<HashSet<_>>()
            .len()
            == 2)
}
/// 对有碎片证据的二维簇选择正文宿主，用其基线和视觉行编号承载附属成分。
fn cluster(rows: &[Row], h: f64, width: f64, tables: &[Box4], size: Size) -> Result<Option<Item>> {
    if rows.len() < 2 || caption(rows) {
        return Ok(None);
    }
    let ids = rows
        .iter()
        .filter_map(|r| r.line.visual_row_id)
        .collect::<HashSet<_>>();
    if ids.len() < 2
        || rows
            .iter()
            .any(|r| tables.iter().any(|&t| intersects(r.line.bbox, t)))
    {
        return Ok(None);
    }
    let bounds = rows.iter().map(|r| r.b).reduce(geo::union_pair).unwrap();
    if bounds[3] - bounds[1] > 3. * h
        || !rows
            .iter()
            .any(|r| r.h <= 0.88 * h || r.line.font_coverage < 0.75)
    {
        return Ok(None);
    }
    let body = |r: &Row| r.h >= 0.8 * h && r.line.font_coverage >= 0.75;
    let pair = paired(rows, h)?;
    let formula = !(pair
        || rows
            .iter()
            .any(|r| body(r) && r.width() >= (4. * h).max(0.35 * width)));
    if formula && (ids.len() < 3 || bounds[2] - bounds[0] > 0.6 * width) {
        return Ok(None);
    }
    Ok(Some(fuse(rows, h, formula, pair, size)?))
}
/// 对已确认的二维文本簇复用相同的锚行打分，不再次执行候选筛选。
pub(crate) fn fuse(rows: &[Row], h: f64, formula: bool, pair: bool, size: Size) -> Result<Item> {
    let bounds = union(rows.iter().map(|r| r.b)).unwrap();
    let body = |r: &Row| r.h >= 0.8 * h && r.line.font_coverage >= 0.75;
    let mut best = None;
    for r in rows {
        let x = r.line;
        let support = rows
            .iter()
            .filter(|s| s.i != r.i)
            .map(|s| geo::axis_overlap(r.b, s.b, 1, false))
            .sum::<f64>();
        let peers = rows
            .iter()
            .filter(|s| {
                s.i != r.i && x.visual_row_id.is_some() && s.line.visual_row_id == x.visual_row_id
            })
            .count();
        let score = (
            body(r),
            peers,
            support,
            r.width(),
            -(geo::center(r.b)[1] - geo::center(bounds)[1]).abs(),
            -(x.source_index as f64),
        );
        if best.is_none_or(|(prev, _)| score > prev) {
            best = Some((score, x))
        }
    }
    let host = best.unwrap().1;
    let mut members = rows.iter().map(|r| r.line).collect::<Vec<_>>();
    members.sort_by_key(|l| l.source_index);
    let text = members
        .iter()
        .map(|l| l.text.trim_matches(ucd::is_space))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(if pair { "" } else { " " });
    let mut out = assemble(text, &members);
    out.semantic_type = host.semantic_type.clone();
    out.baseline = host.baseline;
    out.visual_row_id = host.visual_row_id;
    out.run_index = host.run_index;
    out.effective_height = host.effective_height;
    out.em_height = if host.em_height != 0. {
        host.em_height
    } else {
        host.effective_height
    };
    out.font_signature = host.font_signature.clone();
    out.font_coverage = host.font_coverage;
    out.dominant_font_weight = host.dominant_font_weight;
    out.median_glyph_width = host.median_glyph_width;
    out.restored_inline_cluster = true;
    out.compact_formula_cluster = formula;
    out.inline_math_regions.extend(
        members
            .iter()
            .filter(|&&l| formula || !std::ptr::eq(l, host))
            .map(|l| l.bbox),
    );
    if !out.chars.is_empty() {
        out.fill(size)?
    }
    Ok(out)
}
/// 分栏后每个非跨栏区间独立检查二维片段；被使用的来源在最后统一删除。
pub(crate) fn inline(mut lines: Vec<Item>, size: Size, tables: &[Box4]) -> Result<Vec<Item>> {
    if lines.len() < 2 {
        return Ok(lines);
    }
    let mut removed = HashSet::new();
    let mut added = vec![];
    for (angle, rows) in oriented(&lines, size) {
        if rows.len() < 2 {
            continue;
        }
        let width = size[usize::from(matches!(angle, 90 | 270))];
        let h = median(rows.iter().map(|r| r.h).collect());
        for mut lane in lanes::infer(&rows, width, h, true) {
            if lane.span || lane.rows.len() < 2 {
                continue;
            }
            lane.rows.sort_by(Row::cmp);
            let h = median(lane.rows.iter().map(|r| r.h).collect());
            for group in components(&lane.rows, false, |a, b| connected(a, b, h, tables, width)) {
                if let Some(item) =
                    cluster(&group, h, (lane.right - lane.left).max(0.1), tables, size)?
                {
                    removed.extend(group.iter().map(|r| r.line.source_index));
                    added.push(item);
                }
            }
        }
    }
    lines.retain(|l| !removed.contains(&l.source_index));
    lines.extend(added);
    sort(&mut lines, size);
    Ok(lines)
}
/// 原生横排、旋转行和二维行内片段使用同一个确定性的聚合顺序。
pub fn merge_text_line_clusters(
    lines: Vec<Item>,
    size: Size,
    tables: &[Box4],
) -> Result<Vec<Item>> {
    let lines = baseline(lines, size, tables)?;
    baseline(inline(lines, size, tables)?, size, tables)
}
pub(crate) mod dense;

pub(crate) mod resolved;
