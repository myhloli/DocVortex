//! 只在原始分段完整且几何紧密时恢复被水平空隙拆开的视觉行。
use super::*;
/// 检查分段连续性、跨栏风险、表格相交、同基线和横向占用率，输出视觉顺序。
fn eligible(
    rows: &mut [Row],
    size: Size,
    tables: &[Box4],
    lanes: &HashMap<i64, (i32, usize)>,
) -> Result<bool> {
    if rows.len() < 2 {
        return Ok(false);
    }
    let f = rows[0].line;
    rows.sort_by_key(|r| r.line.run_index);
    if rows.iter().enumerate().any(|(i, r)| {
        let l = r.line;
        !l.split_from_row
            || l.preserve_split_boundary
            || l.run_index != i
            || l.semantic_type != f.semantic_type
            || l.formula_candidate_only != f.formula_candidate_only
            || l.font_signature != f.font_signature
            || tables.iter().any(|&t| intersects(l.bbox, t))
    }) {
        return Ok(false);
    }
    let lane = lanes.get(&f.source_index);
    let same = lane.is_some() && rows.iter().all(|r| lanes.get(&r.line.source_index) == lane);
    rows.sort_by(|a, b| a.b[0].total_cmp(&b.b[0]).then_with(|| a.cmp(b)));
    if !same {
        if (3..=6).contains(&rows.len()) {
            return Ok(false);
        }
        if rows.len() == 2 {
            let a = rows[0].b[2] - rows[0].b[0];
            let b = rows[1].b[2] - rows[1].b[0];
            if a.min(b) > 0.35 * a.max(b) {
                return Ok(false);
            }
        }
    }
    let h = median(rows.iter().map(|r| r.h).collect());
    let widths = rows
        .iter()
        .map(|r| r.line.glyph_width(size))
        .collect::<Result<Vec<_>>>()?;
    let w = measure(widths.into_iter().flatten()).unwrap_or_default();
    let gap = if same {
        12_f64.max(1.75 * h).max(3. * w)
    } else {
        8_f64.max(2. * h).max(2.5 * w)
    };
    if rows
        .windows(2)
        .any(|rs| !aligned(rs[0].b, rs[0].h, rs[1].b, rs[1].h, Some(gap)))
    {
        return Ok(false);
    }
    let b = union(rows.iter().map(|r| r.b)).unwrap();
    let occupied = rows.iter().map(|r| r.b[2] - r.b[0]).sum::<f64>();
    let minimum = match (rows.len(), same) {
        (2, true) => 0.8,
        (2, false) => 0.85,
        _ => 0.65,
    };
    Ok(occupied / (b[2] - b[0]).max(0.1) >= minimum)
}
/// 恢复视觉行后清除原切分状态，保留来源和段落标记并重新计算字形统计。
pub(crate) fn collapse(rows: &[Row], size: Size) -> Result<Item> {
    let m = rows.iter().map(|r| r.line).collect::<Vec<_>>();
    let mut s = String::new();
    for (i, r) in rows.iter().enumerate() {
        if i > 0 && r.b[0] > rows[i - 1].b[2] {
            s.push(' ')
        }
        s.push_str(r.line.text.trim_matches(ucd::is_space));
    }
    let mut out = assemble(s.trim_matches(ucd::is_space).to_owned(), &m);
    out.split_from_row = false;
    out.baseline = measure(m.iter().filter_map(|l| l.baseline));
    out.visual_row_id = m[0].visual_row_id;
    out.effective_height = median(rows.iter().map(|r| r.h).collect());
    out.em_height = out.effective_height;
    let body = bullet(&m);
    out.font_signature = body.unwrap_or(m[0]).font_signature.clone();
    out.font_coverage = body.map_or_else(
        || m.iter().map(|l| l.font_coverage).reduce(f64::min).unwrap(),
        |l| l.font_coverage,
    );
    out.dominant_font_weight = measure(m.iter().filter_map(|l| l.dominant_font_weight));
    out.median_glyph_width = measure(m.iter().filter_map(|l| l.median_glyph_width));
    if !out.chars.is_empty() {
        out.fill(size)?
    }
    Ok(out)
}
/// 分方向确定非通栏行所属栏位，合并后的行重新按视觉顺序进入公式识别。
pub(crate) fn restore(mut ls: Vec<Item>, size: Size, tables: &[Box4]) -> Result<Vec<Item>> {
    if ls.len() < 3 {
        return Ok(ls);
    }
    let mut groups = IndexMap::<_, Vec<Row>>::new();
    for (i, l) in ls.iter().enumerate() {
        if let Some(id) = l.visual_row_id {
            groups
                .entry((l.angle, id))
                .or_default()
                .push(Row::at(i, l, size))
        }
    }
    if groups
        .values()
        .any(|g| g.len() >= 2 && g.iter().all(|r| r.line.split_from_row))
    {
        let mut lanes = HashMap::new();
        for (angle, rows) in oriented(&ls, size) {
            let h = median(rows.iter().map(|r| r.h).collect());
            let w = size[usize::from(matches!(angle, 90 | 270))];
            for (n, lane) in lanes::infer(&rows, w, h, true).into_iter().enumerate() {
                if !lane.span {
                    for r in lane.rows {
                        lanes.insert(r.line.source_index, (angle, n));
                    }
                }
            }
        }
        let mut used = HashSet::new();
        let mut add = vec![];
        for mut rows in groups.into_values() {
            if eligible(&mut rows, size, tables, &lanes)? {
                add.push(collapse(&rows, size)?);
                used.extend(rows.iter().map(|r| r.line.source_index));
            }
        }
        ls.retain(|l| !used.contains(&l.source_index));
        ls.extend(add);
    }
    sort(&mut ls, size);
    Ok(ls)
}
