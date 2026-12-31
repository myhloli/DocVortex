//! 按局部方向聚合表格横线、竖轨和文本片段，记录原件坐标以便后续认领。
use super::*;
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(crate) struct Rule {
    pub bbox: Box4,
    pub original_bbox: Box4,
    pub orientation: Orientation,
    pub width: f64,
}
impl Rule {
    /// 取局部规则线的中轴高度。
    pub fn y(&self) -> f64 {
        geo::center(self.bbox)[1]
    }
    /// 取局部规则线的中轴横坐标。
    pub fn x(&self) -> f64 {
        geo::center(self.bbox)[0]
    }
}
/// 在转正坐标中重新按长边确定方向。
pub(crate) fn axes(drawings: &[PdfDrawingLine], size: Size, angle: i32) -> Vec<Rule> {
    drawings
        .iter()
        .map(|d| {
            let b = geo::rotate(d.bbox, size, angle);
            Rule {
                bbox: b,
                original_bbox: d.bbox,
                orientation: if width(b) >= height(b) {
                    Orientation::Horizontal
                } else {
                    Orientation::Vertical
                },
                width: d.width,
            }
        })
        .collect()
}
#[derive(Debug, Clone, Copy)]
pub(crate) struct Fragment<'a> {
    pub line: &'a Item,
    pub b: Box4,
}
#[derive(Debug, Clone)]
pub(super) struct Row<'a> {
    pub fragments: Vec<Fragment<'a>>,
    pub center: f64,
    pub bbox: Box4,
    pub visual: Option<usize>,
}
/// 保留源行身份，片段按各自角度转正。
pub(super) fn fragments<'a>(
    lines: impl Iterator<Item = &'a Item>,
    size: Size,
) -> Vec<Fragment<'a>> {
    lines
        .map(|line| Fragment {
            line,
            b: line.local(size),
        })
        .collect()
}
/// 表格使用转正后的几何高度作为片段尺度。
pub(super) fn em(fs: &[Fragment]) -> f64 {
    let values = fs
        .iter()
        .map(|f| height(f.b))
        .filter(|&h| h > 0.)
        .collect::<Vec<_>>();
    if values.is_empty() {
        1.
    } else {
        median(values).max(0.1)
    }
}
/// 先按 PDF 原生同行编号组行，剩余片段通过几何中心归类，最终使用稳定的横坐标顺序。
pub(super) fn rows<'a>(fs: &[Fragment<'a>], em: f64) -> Vec<Row<'a>> {
    let items = fs
        .iter()
        .map(|f| {
            (
                geo::center(f.b)[1],
                f.b[0],
                f.line.visual_row_id.map(|v| v as i64),
            )
        })
        .collect::<Vec<_>>();
    let groups =
        docvortex_core::rule_text::fragment_row_groups(&items, (0.5 * em).max(2.), |ids| {
            Ok::<_, std::convert::Infallible>(fmean(
                &ids.iter().map(|&i| items[i].0).collect::<Vec<_>>(),
            ))
        })
        .unwrap();
    let mut out = vec![];
    for mut group in groups {
        group.sort_by(|&a, &b| items[a].1.partial_cmp(&items[b].1).unwrap());
        let center = table::grid::sum(group.iter().map(|&i| items[i].0)) / group.len() as f64;
        let fragments = group.iter().map(|&i| fs[i]).collect::<Vec<_>>();
        let bbox = union(fragments.iter().map(|f| f.b)).unwrap();
        let mut ids = fragments.iter().filter_map(|f| f.line.visual_row_id);
        let visual = ids.next().filter(|id| ids.all(|v| v == *id));
        out.push(Row {
            fragments,
            center,
            bbox,
            visual,
        });
    }
    out.sort_by(|a, b| a.center.total_cmp(&b.center));
    out
}
/// 按每组首条横线的左右端点归档，并移除中心距离不超过一点的重复描边。
pub(super) fn long_rules(
    axes: &[Rule],
    em: f64,
    length: Option<f64>,
    tolerance: Option<f64>,
) -> Vec<Vec<Rule>> {
    let min = length.unwrap_or((10. * em).max(40.));
    let t = tolerance.unwrap_or((2. * em).max(4.));
    let mut ls = axes
        .iter()
        .copied()
        .filter(|r| r.orientation == Orientation::Horizontal && width(r.bbox) >= min)
        .collect::<Vec<_>>();
    ls.sort_by(|a, b| {
        [0, 2, 1]
            .map(|i| a.bbox[i])
            .partial_cmp(&[0, 2, 1].map(|i| b.bbox[i]))
            .unwrap()
    });
    let mut groups = Vec::<Vec<Rule>>::new();
    for r in ls {
        if let Some(g) = groups.iter_mut().find(|g| {
            [0, 2]
                .iter()
                .all(|&i| (g[0].bbox[i] - r.bbox[i]).abs() <= t)
        }) {
            g.push(r)
        } else {
            groups.push(vec![r])
        }
    }
    for g in &mut groups {
        g.sort_by(|a, b| a.y().total_cmp(&b.y()));
        g.dedup_by(|a, b| (a.y() - b.y()).abs() <= 1.)
    }
    groups.retain(|g| g.len() >= 2);
    groups
}
/// 每个坐标与所在轨道当前的精确均值比较，避免连续误差将多列粘连。
pub(super) fn clusters(mut coords: Vec<f64>, t: f64) -> Vec<f64> {
    coords.sort_by(f64::total_cmp);
    let mut start = 0;
    let mut out = vec![];
    for i in 1..coords.len() {
        let center = exact_mean(&coords[start..i]);
        if (coords[i] - center).abs() > t {
            out.push(center);
            start = i
        }
    }
    if start < coords.len() {
        out.push(exact_mean(&coords[start..]))
    }
    out
}
/// 相邻两横边共享完整的外轨或至少两条内轨时，判为同一表格。
pub(super) fn connected(a: Rule, b: Rule, lines: &[Rule], em: f64) -> bool {
    let left = a.bbox[0].max(b.bbox[0]);
    let right = a.bbox[2].min(b.bbox[2]);
    let t = (2. * em).max(4.);
    if (right - left).max(0.) / width(a.bbox).max(width(b.bbox)).max(0.1) < 0.9
        || [0, 2].iter().any(|&i| (a.bbox[i] - b.bbox[i]).abs() > t)
    {
        return false;
    }
    let gap = (0.25 * em).max(1.);
    let positions = clusters(
        lines
            .iter()
            .filter(|r| {
                r.orientation == Orientation::Vertical
                    && r.bbox[1] <= a.y() + gap
                    && r.bbox[3] >= b.y() - gap
                    && (left - gap..=right + gap).contains(&r.x())
            })
            .map(Rule::x)
            .collect(),
        gap,
    );
    [left, right]
        .iter()
        .all(|x| positions.iter().any(|v| (v - x).abs() <= t))
        || positions
            .iter()
            .filter(|&&v| left + gap < v && v < right - gap)
            .take(2)
            .count()
            >= 2
}
/// 根据竖线连通性把同宽但不相关的横线区间切开。
pub(super) fn split(groups: &[Vec<Rule>], axes: &[Rule], em: f64, min: usize) -> Vec<Vec<Rule>> {
    groups
        .iter()
        .flat_map(|g| g.chunk_by(|a, b| connected(*a, *b, axes, em)))
        .filter(|g| g.len() >= min)
        .map(<[Rule]>::to_vec)
        .collect()
}
/// 返回具有相邻连通轨道的水平组件。
pub(super) fn grids(axes: &[Rule], em: f64) -> Vec<Vec<Rule>> {
    split(&long_rules(axes, em, None, None), axes, em, 2)
}
/// 贯穿首末两条规则线九成距离的竖线形成列轨。
pub(super) fn tracks(rules: &[Rule], axes: &[Rule], em: f64) -> Vec<f64> {
    let top = rules[0].y();
    let bottom = rules.last().unwrap().y();
    let h = (bottom - top).max(0.1);
    let b = union(rules.iter().map(|r| r.bbox)).unwrap();
    let t = (0.25 * em).max(2.);
    let coords = axes
        .iter()
        .filter(|r| {
            r.orientation == Orientation::Vertical
                && (r.bbox[3].min(bottom) - r.bbox[1].max(top)).max(0.) / h >= 0.9
                && (b[0] - t..=b[2] + t).contains(&r.x())
        })
        .map(Rule::x)
        .collect();
    clusters(coords, (0.1 * em).max(1.))
}
/// 严格落在相邻竖线内的片段中心才贡献列占用。
pub(super) fn occupied<'a, 'b: 'a>(
    rows: impl Iterator<Item = &'a Row<'b>>,
    positions: &[f64],
) -> usize {
    rows.flat_map(|r| &r.fragments)
        .filter_map(|f| {
            let x = geo::center(f.b)[0];
            positions.windows(2).position(|v| v[0] < x && x < v[1])
        })
        .collect::<HashSet<_>>()
        .len()
}
/// 除了闭合外框，至少两行具有一致的物理列且各有两列文字时，排除误认的柱形图。
pub(crate) fn multicolumn(s: &Source, em: f64, region: Box4) -> Vec<Box4> {
    let axes = axes(&s.drawings, s.size, 0);
    let grids = grids(&axes, em);
    if grids.is_empty() {
        return vec![];
    }
    let fs = fragments(s.lines.iter().filter(|l| l.angle == 0), s.size);
    let rows = rows(&fs, em);
    let t = (0.25 * em).max(2.);
    let mut out = vec![];
    for component in grids.iter().filter(|g| g.len() >= 4) {
        let b = union(component.iter().map(|r| r.bbox)).unwrap();
        if geo::overlap(region, b, false) < 0.95
            || s.snap
                .objects
                .form_bboxes
                .iter()
                .any(|&v| geo::overlap(b, v, true) >= 0.5)
        {
            continue;
        }
        let edge = tracks(component, &axes, em);
        if edge.len() < 2
            || (edge[0] - b[0])
                .abs()
                .max((edge.last().unwrap() - b[2]).abs())
                > t
        {
            continue;
        }
        let mut proven = Vec::<Vec<f64>>::new();
        for pair in component.windows(2) {
            let (lo, hi) = (pair[0].y(), pair[1].y());
            let mid = (lo + hi) / 2.;
            if !(region[1] < mid && mid < region[3]) {
                continue;
            }
            let positions = tracks(pair, &axes, em);
            let covered = positions
                .windows(2)
                .filter(|v| {
                    let x = (v[0] + v[1]) / 2.;
                    region[0] < x && x < region[2]
                })
                .count();
            if covered < 2
                || occupied(
                    rows.iter().filter(|r| lo < r.center && r.center < hi),
                    &positions,
                ) < 2
            {
                continue;
            }
            if proven.iter().any(|v| {
                v.len() == positions.len()
                    && v.iter().zip(&positions).all(|(a, b)| (a - b).abs() <= t)
            }) {
                out.push(b);
                break;
            }
            proven.push(positions)
        }
    }
    out
}
impl<'a> Row<'a> {
    /// 对裁剪后的行使用补偿求和重算中心，保留原始视觉行身份。
    pub(super) fn regroup(fragments: Vec<Fragment<'a>>, visual: Option<usize>) -> Option<Self> {
        let bbox = union(fragments.iter().map(|f| f.b))?;
        let center = table::grid::sum(fragments.iter().map(|f| cy(f.b))) / fragments.len() as f64;
        Some(Self {
            bbox,
            center,
            fragments,
            visual,
        })
    }
    /// 依据片段中心进入横向走廊，片段始终按横坐标稳定排序。
    pub(super) fn clip(&self, b: Box4, margin: f64) -> Option<Self> {
        let mut fs = self
            .fragments
            .iter()
            .copied()
            .filter(|f| (b[0] - margin..=b[2] + margin).contains(&cx(f.b)))
            .collect::<Vec<_>>();
        fs.sort_by(|x, y| x.b[0].total_cmp(&y.b[0]));
        Self::regroup(fs, self.visual)
    }
    /// 只用非空片段构造用于标记识别的行文本。
    pub(super) fn text(&self) -> String {
        self.fragments
            .iter()
            .map(|f| f.line.text.trim_matches(ucd::is_space))
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
    /// 片段来源标识按原有顺序返回，允许同一行有重复成员。
    pub(super) fn indices(&self) -> impl Iterator<Item = i64> + '_ {
        self.fragments.iter().map(|f| f.line.source_index)
    }
}
