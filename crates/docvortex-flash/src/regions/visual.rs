//! 为图注边界和布局诊断保留独立的物理表格证据。横竖轨、三线表和重复底纹分别判定。
use super::*;
use rules::{Row, Rule};
#[derive(Serialize, Clone, Debug, PartialEq)]
pub(crate) struct Visual {
    pub bbox: Box4,
    pub rows: usize,
    pub columns: usize,
    pub support: &'static str,
}
/// 数值列允许金额单位、分组符号、负号以及中英文百分号。
fn number(t: &str) -> bool {
    re!(r"^[\s$€£¥+\-−(]*\d[\d.,’'\s]*[%％]?[\s)$€£¥]*$").is_match(t)
}
/// 检验列轨中实际有三列以上文字的行，稀疏横线组合则补验数值和稳定列数。
fn ruled(groups: &[Vec<Rule>], axes: &[Rule], rows: &[Row], em: f64, out: &mut Vec<Visual>) {
    for group in groups.iter().filter(|g| g.len() >= 3) {
        let extent = union(group.iter().map(|l| l.bbox)).unwrap();
        let tracks = rules::tracks(group, axes, em);
        if group.len() >= 4
            && tracks.len() >= 4
            && (tracks[0] - extent[0])
                .abs()
                .max((tracks.last().unwrap() - extent[2]).abs())
                <= 0.4 * em
        {
            let occupied = group
                .windows(2)
                .filter(|pair| {
                    rules::occupied(
                        rows.iter()
                            .filter(|r| pair[0].y() < r.center && r.center < pair[1].y()),
                        &tracks,
                    ) >= 3
                })
                .count();
            if occupied >= 3 {
                out.push(Visual {
                    bbox: extent,
                    rows: occupied,
                    columns: tracks.len() - 1,
                    support: "闭合横竖轨",
                });
                continue;
            }
        }
        for g in group.windows(3) {
            let bbox = union(g.iter().map(|l| l.bbox)).unwrap();
            if height(bbox) > 9. * em {
                continue;
            }
            let dense = rows
                .iter()
                .filter(|r| {
                    r.fragments.len() >= 3
                        && r.fragments
                            .iter()
                            .all(|f| geo::overlap(f.b, bbox, false) >= 0.85)
                })
                .collect::<Vec<_>>();
            if dense.len() < 3
                || dense[0].center >= g[1].y()
                || dense.last().unwrap().center <= g[1].y()
            {
                continue;
            }
            let numeric = dense
                .iter()
                .filter(|r| {
                    r.fragments[0].line.text.chars().any(ucd::is_alpha)
                        && r.fragments
                            .iter()
                            .rev()
                            .take(2)
                            .all(|f| number(&f.line.text))
                })
                .count();
            let columns = bands::columns(&dense, em).0;
            if numeric >= 2 && columns >= 3 {
                out.push(Visual {
                    bbox,
                    rows: dense.len(),
                    columns,
                    support: "重复列轨与三条横线",
                })
            }
        }
    }
}
/// 连续四行包含两行双列底纹时合并各行的标签和最右两列数值。
fn flush(band: &mut Vec<([Box4; 3], bool)>, out: &mut Vec<Visual>) {
    if band.len() >= 4 && band.iter().filter(|r| r.1).count() >= 2 {
        out.push(Visual {
            bbox: union(band.iter().flat_map(|r| r.0)).unwrap(),
            rows: band.len(),
            columns: 3,
            support: "重复底纹与数值列轨",
        })
    }
    band.clear();
}
/// 列中心或标签左边界失去对齐时结束当前底纹区。
fn shaded(fills: &[Box4], rows: &[Row], em: f64, out: &mut Vec<Visual>) {
    if fills.len() < 4 {
        return;
    }
    let mut band: Vec<([Box4; 3], bool)> = vec![];
    for r in rows.iter().filter(|r| r.fragments.len() >= 3) {
        let label = r.fragments[0];
        if !label.line.text.chars().any(ucd::is_alpha) {
            continue;
        }
        let mut numbers = r.fragments[1..]
            .iter()
            .rev()
            .filter(|f| number(&f.line.text))
            .map(|f| f.b);
        let (Some(right), Some(left)) = (numbers.next(), numbers.next()) else {
            continue;
        };
        let x = |b| geo::center(b)[0];
        if x(right) - x(left) < 4. * em || left[0] - label.b[2] < 0.5 * em {
            continue;
        }
        let pair = [left, right];
        let highlighted = pair
            .iter()
            .all(|&v| fills.iter().any(|&b| geo::contains(b, [x(v), r.center])));
        if let Some(last) = band.last()
            && (label.b[1] - last.0[0][3] > 4.5 * em
                || (label.b[0] - band[0].0[0][0]).abs() > 2. * em
                || pair
                    .iter()
                    .zip(&band[0].0[1..])
                    .any(|(&a, &b)| (x(a) - x(b)).abs() > 1.8 * em))
        {
            flush(&mut band, out)
        }
        band.push(([label.b, left, right], highlighted))
    }
    flush(&mut band, out)
}
/// 收集可由排版和绘制双向佐证的原生表格，不重复抽取页面。
pub(crate) fn collect(s: &Source) -> Vec<Visual> {
    if s.drawings
        .iter()
        .filter(|d| d.orientation == Orientation::Horizontal)
        .count()
        < 3
        || s.lines.len() < 9
    {
        return vec![];
    }
    let fs = rules::fragments(
        s.lines
            .iter()
            .filter(|l| l.angle == 0 && !l.text.trim_matches(ucd::is_space).is_empty()),
        s.size,
    );
    let heights = fs
        .iter()
        .map(|f| height(f.b))
        .filter(|&h| h > 0.)
        .collect::<Vec<_>>();
    if heights.len() < 9 {
        return vec![];
    }
    let em = median(heights);
    let axes = rules::axes(&s.drawings, s.size, 0);
    let groups = rules::long_rules(&axes, em, None, None);
    let fills = s
        .snap
        .paths
        .iter()
        .filter(|p| {
            p.fill_visible
                && p.fill_rgba.is_some_and(|c| {
                    c[..3].iter().any(|&v| v > 0) && c[..3].iter().any(|&v| v < 245)
                })
        })
        .flat_map(|p| &p.rectangle_bboxes)
        .copied()
        .filter(|&r| (0.55 * em..=2.2 * em).contains(&height(r)) && width(r) >= 2. * em)
        .collect::<Vec<_>>();
    let mut out = vec![];
    if !fills.is_empty() || groups.iter().any(|g| g.len() >= 3) {
        let rows = rules::rows(&fs, em);
        ruled(&groups, &axes, &rows, em, &mut out);
        shaded(&fills, &rows, em, &mut out)
    }
    out
}
