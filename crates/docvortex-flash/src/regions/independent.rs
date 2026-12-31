//! 图形内与图形等宽的独立描边网格，仅在边数、行列和文字覆盖均吻合时切分矢量区域。
use super::*;
/// 网格纵向包含在矢量区域内，左右边界分别贴近图形边界。
fn fits(b: Box4, g: Box4) -> bool {
    b[1] >= g[1]
        && b[3] <= g[3]
        && width(b) > 0.
        && (b[0] - g[0]).abs().max((b[2] - g[2]).abs()) <= 0.025 * width(b)
}
/// 依次从矢量区域中扣除独立网格，保留上下非空部分。
pub(crate) fn split(mut graphics: Vec<Box4>, tables: &[Box4]) -> Vec<Box4> {
    let mut order = tables.to_vec();
    order.sort_by(|a, b| a.partial_cmp(b).unwrap());
    for b in order {
        let mut result = vec![];
        for g in graphics {
            if fits(b, g) {
                for (y, z) in [(g[1], b[1]), (b[3], g[3])] {
                    if z > y {
                        result.push([g[0], y, g[2], z])
                    }
                }
            } else {
                result.push(g)
            }
        }
        graphics = result
    }
    graphics
}
/// 轴线上下或左右端点均与表体外缘吻合。
fn full(b: Box4, p: Box4, i: usize, t: f64) -> bool {
    (p[i] - b[i]).abs().max((p[i + 2] - b[i + 2]).abs()) <= t
}
/// 提取完整贯穿的横纵轨道，外侧两条必须同时存在。
fn tracks(s: &Source, b: Box4, t: f64, i: usize) -> Option<Vec<f64>> {
    let o = if i == 0 {
        Orientation::Vertical
    } else {
        Orientation::Horizontal
    };
    let mut v = s
        .drawings
        .iter()
        .filter(|d| d.orientation == o && full(b, d.bbox, 1 - i, t))
        .map(|d| geo::center(d.bbox)[i])
        .filter(|x| (b[i]..=b[i + 2]).contains(x))
        .collect::<Vec<_>>();
    v.sort_by(f64::total_cmp);
    v.dedup();
    (v.len() >= 4 - i && v[0] - b[i] <= t && b[i + 2] - v.last()? <= t).then_some(v)
}
/// 将单路径网格与独立外框加多组短线两种写法投影为相同的轨道计数。
pub(super) fn detect(s: &Source, excluded: &[Box4], graphics: &[Box4]) -> Vec<Candidate> {
    if graphics.is_empty() || s.drawings.len() < 7 {
        return vec![];
    }
    s.snap
        .paths
        .iter()
        .filter_map(|p| {
            let b = p.bbox;
            let t = 0.025 * width(b).min(height(b));
            if p.form_depth != 0
                || p.fill_visible
                || !p.stroke_visible
                || p.segment_count < 11 && p.segment_count != 5
                || t <= 0.
                || !graphics.iter().any(|&g| fits(b, g))
                || blocked(b, excluded, 0.15)
            {
                return None;
            }
            let ys = tracks(s, b, t, 1)?;
            let xs = tracks(s, b, t, 0)?;
            let mut count = i64::from(p.segment_count);
            if p.segment_count == 5 {
                count += s
                    .snap
                    .paths
                    .iter()
                    .filter(|q| {
                        let v = q.bbox;
                        q.form_depth == 0
                            && q.stroke_visible
                            && !q.fill_visible
                            && q.segment_count % 2 == 0
                            && v[0] >= b[0] - t
                            && v[1] >= b[1] - t
                            && v[2] <= b[2] + t
                            && v[3] <= b[3] + t
                            && (full(b, v, 0, t) || full(b, v, 1, t))
                    })
                    .map(|q| i64::from(q.segment_count))
                    .sum::<i64>()
            }
            if count != 2 * (xs.len() + ys.len()) as i64 - 3 {
                return None;
            }
            let lines = s
                .lines
                .iter()
                .filter(|l| l.angle == 0 && geo::contains(b, geo::center(l.ink())))
                .collect::<Vec<_>>();
            if lines.is_empty() || lines.iter().any(|l| geo::overlap(l.ink(), b, false) < 0.98) {
                return None;
            }
            let verified = Verification {
                verified_region_rows: ys.len() - 1,
                verified_region_columns: xs.len() - 1,
                verified_grid_tracks: (p.segment_count == 5).then_some((xs, ys)),
                ..Default::default()
            };
            Some(Candidate {
                verification: Some(verified),
                line_indices: lines.into_iter().map(|l| l.source_index).collect(),
                ..Candidate::horizontal(b, 80.)
            })
        })
        .collect()
}
