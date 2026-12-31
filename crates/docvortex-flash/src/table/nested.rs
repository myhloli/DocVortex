//! 识别右侧子表及左侧跨行说明，逐格检查层级组合能否保留所有原始字符。
use super::*;
#[derive(Serialize)]
pub(super) struct Evidence {
    bbox: Box4,
    child: Option<Candidate>,
}
/// 平移局部坐标，保留原始尺寸与方向证据。
fn shift([x, y, u, v]: Box4, l: f64, t: f64) -> Box4 {
    [x - l, y - t, u - l, v - t]
}
/// 选入中心位于半开区域内的字形，若只取到半个词元则放弃。
fn subset(t: &Text, [l, a, r, b]: Box4) -> Option<Text> {
    let ids = t
        .glyphs
        .iter()
        .filter(|g| {
            let [x, y] = geo::center(g.bbox);
            l <= x && x < r && a <= y && y < b
        })
        .map(|g| g.glyph_id)
        .collect::<HashSet<_>>();
    let mut mapping = HashMap::new();
    let mut rows = vec![];
    for row in &t.rows {
        let mut tokens = row
            .tokens
            .iter()
            .filter(|q| q.glyph_ids.iter().any(|id| ids.contains(id)))
            .cloned()
            .collect::<Vec<_>>();
        if tokens.is_empty() {
            continue;
        }
        for token in &mut tokens {
            if !token.glyph_ids.iter().all(|id| ids.contains(id)) {
                return None;
            }
            token.bbox = shift(token.bbox, l, a)
        }
        let i = rows.len();
        mapping.insert(row.row_index, i);
        rows.push(Row {
            row_index: i,
            bbox: union(tokens.iter().map(|v| v.bbox)),
            tokens,
            glyph_ids: row
                .glyph_ids
                .iter()
                .filter(|id| ids.contains(id))
                .copied()
                .collect(),
        })
    }
    if rows.is_empty() {
        return None;
    }
    let mut glyphs = vec![];
    for g in t.glyphs.iter().filter(|g| ids.contains(&g.glyph_id)) {
        glyphs.push(Glyph {
            bbox: shift(g.bbox, l, a),
            advance_bbox: g.advance_bbox.map(|v| shift(v, l, a)),
            origin: g.origin.map(|[x, y]| [x - l, y - a]),
            visual_row: *mapping.get(&g.visual_row)?,
            ..g.clone()
        })
    }
    Some(Text {
        glyphs,
        rows,
        median_glyph_height: t.median_glyph_height,
        median_glyph_width: t.median_glyph_width,
    })
}
/// 子表只复用转正后的独立线段，不向子表传递整表的背景矩形。
fn local(size: Size, rules: &[Rule]) -> PdfTablePage {
    let drawing_lines = rules
        .iter()
        .map(
            |&Rule {
                 vertical,
                 pos: p,
                 start: a,
                 end: b,
                 width,
             }| {
                let d = (width / 2.).max(0.05);
                if vertical {
                    NativeTableRule {
                        bbox: [p - d, a, p + d, b],
                        width,
                        orientation: Orientation::Vertical,
                    }
                } else {
                    NativeTableRule {
                        bbox: [a, p - d, b, p + d],
                        width,
                        orientation: Orientation::Horizontal,
                    }
                }
            },
        )
        .collect();
    PdfTablePage {
        page_size: size,
        drawing_lines,
        ..Default::default()
    }
}
/// 子区域需要独立恢复出每格有字、没有跨格的高置信表格。
fn subtable(p: &PdfTablePage, t: &Text, b: Box4) -> Option<Candidate> {
    if t.rows.len() < 3 {
        return None;
    }
    hybrid::build(Region::new(p, b, 0), t, None)
        .into_iter()
        .find(|c| {
            c.score >= 0.98
                && c.text_capture == 1.
                && c.order_consistency == 1.
                && c.rows == t.rows.len()
                && c.cols >= 2
                && c.cells.iter().all(|v| {
                    v.rowspan == 1
                        && v.colspan == 1
                        && !v.content.trim_matches(ucd::is_space).is_empty()
                })
        })
}
/// 子表证据不足以直接输出时，重复列起点仍能阻止粗网格吞掉内容。
fn repeated(t: &Text) -> bool {
    let Some((cols, n)) = mode(t.rows.iter().map(|r| r.tokens.len()).filter(|&c| c >= 2)) else {
        return false;
    };
    if n < 3 || n * 5 < 3 * t.rows.len() {
        return false;
    }
    let mut left = f64::NEG_INFINITY;
    for i in 0..cols {
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        let mut right = f64::NEG_INFINITY;
        for row in t.rows.iter().filter(|r| r.tokens.len() == cols) {
            let b = row.tokens[i].bbox;
            min = min.min(b[0]);
            max = max.max(b[0]);
            right = right.max(b[2])
        }
        if max - min > (0.2 * t.median_glyph_height).max(0.5)
            || min - left < 2. * t.median_glyph_width
        {
            return false;
        }
        left = right
    }
    true
}
/// 只有局部竖线、重复右侧横线、完整子列及较稀的左侧说明同时出现才认定子表。
pub(super) fn find(r: Region, t: &Text) -> Vec<Evidence> {
    if t.glyphs.iter().any(|g| g.writing_angle != Some(0)) {
        return vec![];
    }
    let rules = r.rules();
    if !rules.iter().any(|l| l.vertical) {
        return vec![];
    }
    let w = r.size()[0];
    let tol = (0.12 * t.median_glyph_height).max(0.5);
    let h = rules.iter().filter(|l| !l.vertical).collect::<Vec<_>>();
    let full = h
        .iter()
        .filter(|l| l.length() >= 0.9 * w)
        .map(|l| l.pos)
        .collect::<Vec<_>>();
    let p = local(r.size(), &rules);
    let mut found = Vec::<Evidence>::new();
    for v in rules
        .iter()
        .filter(|l| l.vertical && 0.1 * w < l.pos && l.pos < 0.8 * w)
    {
        let x = v.pos;
        let separators = clusters(
            h.iter()
                .filter(|l| {
                    (l.start - x).abs() <= tol
                        && w - l.end <= 3. * tol
                        && v.start - tol <= l.pos
                        && l.pos <= v.end + tol
                })
                .map(|l| l.pos),
            tol,
        );
        if separators.len() < 3 {
            continue;
        }
        let Some(y) = full
            .iter()
            .copied()
            .filter(|&y| v.start - 2. * tol <= y && y <= v.start)
            .max_by(f64::total_cmp)
        else {
            continue;
        };
        let Some(b) = full
            .iter()
            .copied()
            .filter(|&y| v.end <= y && y <= v.end + 2. * tol)
            .min_by(f64::total_cmp)
        else {
            continue;
        };
        if found
            .iter()
            .any(|e| (x - e.bbox[0]).abs() <= tol && (y - e.bbox[1]).abs() <= tol)
        {
            continue;
        }
        let bbox = [x, y, w, b];
        let Some(sub) = subset(t, bbox).filter(|s| s.rows.len() == separators.len() + 1) else {
            continue;
        };
        let child = subtable(&p, &sub, bbox);
        if child.is_none() && !repeated(&sub) {
            continue;
        }
        if subset(t, [0., y, x, b]).is_some_and(|left| left.rows.len() < sub.rows.len()) {
            found.push(Evidence { bbox, child })
        }
    }
    found
}
/// 子表中每格全部来源必须一一映射到最终网格，跨格分散和多格合并均不通过。
pub(super) fn preserves(c: &Candidate, found: &[Evidence]) -> bool {
    if found.is_empty() {
        return true;
    }
    let owners = c
        .cells
        .iter()
        .enumerate()
        .flat_map(|(i, v)| v.source_char_indices.iter().map(move |&id| (id, i)))
        .collect::<HashMap<_, _>>();
    found.iter().all(|e| {
        let Some(child) = &e.child else { return false };
        let mut seen = HashSet::new();
        child.cells.iter().all(|v| {
            let Some(&i) = v.source_char_indices.first().and_then(|id| owners.get(id)) else {
                return false;
            };
            seen.insert(i)
                && v.source_char_indices
                    .iter()
                    .all(|id| owners.get(id) == Some(&i))
        })
    })
}
/// 把完整的双列前段和唯一末尾子表组合为跨行跨列网格，复核前段字符不变。
pub(super) fn build(r: Region, t: &Text, found: &[Evidence]) -> Option<Candidate> {
    let [e] = found else { return None };
    let child = e.child.as_ref()?;
    let [x, y, w, b] = e.bbox;
    let h = r.size()[1];
    if t.glyphs.iter().any(|g| geo::center(g.bbox)[1] >= b) {
        return None;
    }
    let top = [0., 0., w, y];
    let upper = subtable(&local(r.size(), &r.rules()), &subset(t, top)?, top)?;
    if upper.cols != 2 {
        return None;
    }
    let mut specs = vec![];
    for c in &upper.cells {
        let (l, r, n) = if c.col == 0 {
            (0., x, 1)
        } else {
            (x, w, child.cols)
        };
        specs.push(Spec::new(c.row, c.col, 1, n, [l, c.bbox[1], r, c.bbox[3]]))
    }
    specs.push(Spec::new(upper.rows, 0, child.rows, 1, [0., y, x, h]));
    for c in &child.cells {
        let mut b = shift(c.bbox, -x, -y);
        if c.row + 1 == child.rows {
            b[3] = h
        }
        specs.push(Spec::new(c.row + upper.rows, c.col + 1, 1, 1, b))
    }
    let mut grid = Grid::new(
        "sparse_hybrid",
        upper.rows + child.rows,
        child.cols + 1,
        specs,
    );
    grid.structure_support = upper.score.min(child.score);
    grid.issues.push("evidence=hierarchical_rule_bands".into());
    grid.use_grid_index = true;
    grid.require_atomic_tokens = true;
    let c = grid.build(t)?;
    if c.text_capture != 1. || c.order_consistency != 1. {
        return None;
    }
    let ids = |v: &Cell| {
        v.source_char_indices
            .iter()
            .copied()
            .collect::<HashSet<_>>()
    };
    for a in &upper.cells {
        if ids(a) != ids(c.cells.iter().find(|b| b.row == a.row && b.col == a.col)?) {
            return None;
        }
    }
    preserves(&c, found).then_some(c)
}
