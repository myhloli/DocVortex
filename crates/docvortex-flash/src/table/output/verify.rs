//! 表格结构恢复后的字形守恒与物理列界检查。独立提名不能凭一次投影成功就认领正文。
use super::*;
/// 基线附近的同字体汉字明确表现为过高松框时，沿基线重建字符高度，不改变来源。
pub(super) fn repairs(s: &Source) -> BTreeMap<usize, Box4> {
    let mut groups = HashMap::new();
    for c in &s.chars {
        groups
            .entry((&c.font.name, c.font.weight, c.font.flags))
            .or_insert_with(Vec::new)
            .push(c);
    }
    let mut out = BTreeMap::new();
    for chars in groups.values() {
        let anchors = chars
            .iter()
            .copied()
            .filter(|c| regions::cjk(c) && c.tight_bbox.flatten().is_some() && c.origin.is_some())
            .collect::<Vec<_>>();
        if anchors.len() < 20 {
            continue;
        }
        let em = median(anchors.iter().map(|c| width(c.bbox.0)).collect());
        let loose = median(anchors.iter().map(|c| height(c.bbox.0)).collect());
        let ink = median(
            anchors
                .iter()
                .map(|c| height(c.tight_bbox.flatten().unwrap()))
                .collect(),
        );
        if em <= 0. || loose < 2.2 * em || !(0.5 * em..=1.4 * em).contains(&ink) {
            continue;
        }
        for c in chars {
            let b = c.bbox.0;
            if let Some([_, y]) = c.origin
                && height(b) >= 2. * em
            {
                out.insert(c.char_idx, [b[0], y - 0.85 * em, b[2], y + 0.15 * em]);
            }
        }
    }
    out
}
/// 用相邻横线和其他行稳定的金额右缘确认货币符号是否落入错误的左列。
fn crosses_currency(r: Region, body: &Native, band: Size) -> bool {
    let glyphs = &body.text.glyphs;
    let symbols = glyphs
        .iter()
        .filter(|g| {
            g.text.chars().count() == 1
                && g.text
                    .chars()
                    .next()
                    .is_some_and(|c| ucd::category(c) == "Sc")
        })
        .collect::<Vec<_>>();
    if symbols.is_empty() {
        return false;
    }
    let [l, t, _, _] = r.bbox;
    let em = body.text.median_glyph_height;
    let diffs = body
        .text
        .rows
        .windows(2)
        .map(|v| geo::center(v[1].bbox)[1] - geo::center(v[0].bbox)[1])
        .filter(|&x| x > 0.)
        .collect();
    let window = (2.5 * em).max(1.6 * median(diffs));
    let rules = r
        .page
        .drawing_lines
        .iter()
        .filter(|d| {
            d.orientation == Orientation::Horizontal
                && width(d.bbox) >= 2. * em
                && (band[0] - window..=band[1] + window).contains(&geo::center(d.bbox)[1])
        })
        .map(|d| (d.bbox[0] - l, d.bbox[2] - l, geo::center(d.bbox)[1] - t))
        .collect::<Vec<_>>();
    if rules.len() < 2 {
        return false;
    }
    let owners = body
        .cells
        .iter()
        .flat_map(|c| {
            c.source_char_indices
                .iter()
                .map(move |i| (*i, (c.row, c.col)))
        })
        .collect::<HashMap<_, _>>();
    let digits = glyphs
        .iter()
        .filter(|g| !g.text.is_empty() && g.text.chars().all(ucd::is_decimal))
        .collect::<Vec<_>>();
    for symbol in symbols {
        let owner = owners[&symbol.source_index];
        let [sx, sy] = geo::center(symbol.bbox);
        let near = rules
            .iter()
            .copied()
            .filter(|v| (sy - v.2).abs() <= window)
            .collect::<Vec<_>>();
        for &(a, z, y) in &near {
            if !(a..=z).contains(&sx) {
                continue;
            }
            let mut right = HashMap::new();
            let mut last = None;
            let mut previous = vec![];
            for d in &digits {
                let x = geo::center(d.bbox)[0];
                if (a..=z).contains(&x) {
                    let edge = right.entry(d.visual_row).or_insert(x);
                    *edge = edge.max(d.bbox[2]);
                }
                if d.visual_row != symbol.visual_row {
                    continue;
                }
                let cell = owners[&d.source_index];
                if cell == owner {
                    previous.push(x)
                } else if cell.0 == owner.0 && (a..=z).contains(&x) && d.bbox[0] > symbol.bbox[2] {
                    last = Some(last.unwrap_or(d.bbox[2]).max(d.bbox[2]))
                }
            }
            let Some(last) = last else { continue };
            if previous.is_empty() || previous.iter().any(|x| (a..=z).contains(x)) {
                continue;
            }
            if near.iter().any(|&(u, v, w)| {
                v <= a && (w - y).abs() <= 0.15 * em && previous.iter().any(|x| (u..=v).contains(x))
            }) && right
                .values()
                .filter(|&&x| (x - last).abs() <= 0.5 * em)
                .take(3)
                .count()
                == 3
            {
                return true;
            }
        }
    }
    false
}
/// 核对行列、唯一来源、同一单元的字形是否跨越实体竖线或多行共享列隙。
pub(super) fn accepts(
    r: Region,
    body: &Native,
    v: &regions::Verification,
    expected: &BTreeSet<usize>,
) -> bool {
    let cols = v.verified_region_columns;
    if body.rows != v.verified_region_rows
        || body.cols < 2
        || v.verified_period_columns != 0 && body.cols != v.verified_period_columns
        || cols != 0
            && (body.cols != cols
                || body.cells.len() != body.rows * cols
                || body.cells.iter().any(|c| !c.content.chars().any(alnum)))
    {
        return false;
    }
    let ids = body
        .cells
        .iter()
        .flat_map(|c| &c.source_char_indices)
        .copied()
        .collect::<Vec<_>>();
    let glyphs = body
        .text
        .glyphs
        .iter()
        .map(|g| (g.source_index, g))
        .collect::<BTreeMap<_, _>>();
    if ids.len() != expected.len()
        || &ids.into_iter().collect::<BTreeSet<_>>() != expected
        || !glyphs.keys().eq(expected)
    {
        return false;
    }
    let [l, t, z, b] = r.bbox;
    let em = body.text.median_glyph_height;
    let [top, bottom] = v.verified_region_body_band.unwrap_or([t, b]);
    let rails = r
        .page
        .drawing_lines
        .iter()
        .filter(|d| d.orientation == Orientation::Vertical)
        .map(|d| d.bbox)
        .filter(|p| {
            l + 0.5 * em < p[0]
                && p[0] <= p[2]
                && p[2] < z - 0.5 * em
                && p[3].min(bottom) - p[1].max(top) >= 0.95 * (bottom - top)
        })
        .map(|p| [p[0] - l, p[1] - t, p[2] - l, p[3] - t])
        .collect::<Vec<_>>();
    for c in &body.cells {
        for &[x, y, r, z] in &rails {
            let row = || {
                c.source_char_indices
                    .iter()
                    .map(|i| glyphs[i].bbox)
                    .filter(|&p| (y..=z).contains(&geo::center(p)[1]))
            };
            if row().any(|p| p[2] <= x) && row().any(|p| p[0] >= r) {
                return false;
            }
        }
        if !v.verified_region_gutters.is_empty() {
            let mut boxes = c
                .source_char_indices
                .iter()
                .map(|i| glyphs[i])
                .filter(|g| g.text.chars().any(alnum))
                .map(|g| g.bbox)
                .collect::<Vec<_>>();
            boxes.sort_by(|a, b| a.partial_cmp(b).unwrap());
            if boxes.windows(2).any(|p| {
                v.verified_region_gutters
                    .iter()
                    .any(|&[a, b]| p[0][2] <= a - l && p[1][0] >= b - l)
            }) {
                return false;
            }
        }
    }
    !v.verified_region_body_band
        .is_some_and(|band| crosses_currency(r, body, band))
}
