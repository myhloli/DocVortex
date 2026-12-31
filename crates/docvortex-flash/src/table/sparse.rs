//! 仅用可见的细长线作少线网格的物理证据，多条相近边界保留各自来源。
use super::*;
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rule {
    pub vertical: bool,
    pub pos: f64,
    pub start: f64,
    pub end: f64,
    pub width: f64,
}
impl Rule {
    /// 裁剪后沿主方向的实际长度。
    pub fn length(self) -> f64 {
        self.end - self.start
    }
}
/// 使用已排序组的中间元素计算中位数，避免反复重排原始证据。
pub(super) fn middle<T>(g: &[T], get: impl Fn(&T) -> f64) -> f64 {
    let i = g.len() / 2;
    if g.len() % 2 == 1 {
        get(&g[i])
    } else {
        (get(&g[i - 1]) + get(&g[i])) / 2.
    }
}
/// 按当前组中位数聚合，返回代表位置与全部原成员。
pub(super) fn clusters(values: impl IntoIterator<Item = f64>, tol: f64) -> Vec<(f64, Vec<f64>)> {
    let mut v = values.into_iter().collect::<Vec<_>>();
    v.sort_by(f64::total_cmp);
    let mut groups: Vec<Vec<f64>> = vec![];
    for x in v {
        if let Some(g) = groups
            .last_mut()
            .filter(|g| (x - middle(g, |v| *v)).abs() <= tol)
        {
            g.push(x)
        } else {
            groups.push(vec![x])
        }
    }
    groups
        .into_iter()
        .map(|g| (middle(&g, |v| *v), g))
        .collect()
}
impl Region<'_> {
    /// 排除近方形笔画，保留局部方向、位置、实际覆盖区间和绘图笔宽。
    pub(super) fn rules(self) -> Vec<Rule> {
        let [w, h] = self.size();
        self.page
            .drawing_lines
            .iter()
            .filter_map(|l| {
                let b = self.local(geo::normalize(Some(l.bbox), false)?, 0.)?;
                if width(b) >= (3. * height(b).max(0.1)).max(1.) {
                    Some(Rule {
                        vertical: false,
                        pos: geo::center(b)[1],
                        start: b[0].max(0.),
                        end: b[2].min(w),
                        width: l.width.max(height(b)),
                    })
                } else if height(b) >= (3. * width(b).max(0.1)).max(1.) {
                    Some(Rule {
                        vertical: true,
                        pos: geo::center(b)[0],
                        start: b[1].max(0.),
                        end: b[3].min(h),
                        width: l.width.max(width(b)),
                    })
                } else {
                    None
                }
            })
            .collect()
    }
}
impl Text {
    /// 字形编号延续原表，子表裁剪后不保证连续。
    pub(super) fn index(&self) -> HashMap<usize, &Glyph> {
        self.glyphs.iter().map(|g| (g.glyph_id, g)).collect()
    }
}
/// 生成边界交叉得到的单元规格，末行和末列取半开区间。
pub(super) fn spec(
    x: &[f64],
    y: &[f64],
    row: usize,
    col: usize,
    end_row: usize,
    end_col: usize,
) -> Spec {
    Spec::new(
        row,
        col,
        end_row - row,
        end_col - col,
        [x[col], y[row], x[end_col], y[end_row]],
    )
}
/// 以图形方向、吸附坐标和指定的区间计算覆盖比例。
pub(super) fn separator(rules: &[Rule], vertical: bool, pos: f64, a: f64, b: f64, tol: f64) -> f64 {
    kernel::coverage(
        &rules
            .iter()
            .filter(|r| r.vertical == vertical && (r.pos - pos).abs() <= tol)
            .map(|r| (r.start, r.end))
            .collect::<Vec<_>>(),
        a,
        b,
    )
}
/// 对坐标去重并保持从左至右或从上至下的顺序。
pub(super) fn unique(xs: impl IntoIterator<Item = f64>) -> Vec<f64> {
    let mut v = xs.into_iter().collect::<Vec<_>>();
    v.sort_by(f64::total_cmp);
    v.dedup();
    v
}
impl Candidate {
    /// 拓扑仲裁只比较行列及跨度，不以文本差异替代物理冲突。
    pub(super) fn topology(&self) -> (usize, usize, Vec<[usize; 4]>) {
        let mut spans = self
            .cells
            .iter()
            .map(|c| [c.row, c.col, c.rowspan, c.colspan])
            .collect::<Vec<_>>();
        spans.sort_unstable();
        (self.rows, self.cols, spans)
    }
}
/// 求最小位置，空集合以正无穷表示没有下界证据。
pub(super) fn minimum(v: &[f64]) -> f64 {
    v.iter().copied().fold(f64::INFINITY, f64::min)
}
/// 求最大位置，空集合以负无穷表示没有上界证据。
pub(super) fn maximum(v: &[f64]) -> f64 {
    v.iter().copied().fold(f64::NEG_INFINITY, f64::max)
}
/// 从相邻横竖轨道建立没有合并的基础网格。
pub(super) fn atomic(x: &[f64], y: &[f64]) -> Vec<Spec> {
    (0..y.len() - 1)
        .flat_map(|i| (0..x.len() - 1).map(move |j| spec(x, y, i, j, i + 1, j + 1)))
        .collect()
}
/// 高可信少线网格不接受任何漏字、错序或歧义分配。
pub(super) fn integrity(c: &Candidate, d: &Value) -> bool {
    c.text_capture == 1.
        && c.order_consistency == 1.
        && c.score >= 0.98
        && d["ambiguous_glyph_ratio"].as_f64() == Some(0.)
}
/// 检查源编号只在所有单元格中出现一次。
pub(super) fn complete(c: &Candidate, t: &Text) -> bool {
    let mut seen = HashSet::new();
    c.cells
        .iter()
        .flat_map(|c| &c.source_char_indices)
        .all(|&id| seen.insert(id))
        && seen.len() == t.glyphs.len()
}
/// 投影分组标题或数值表时，只有两边相邻可见字都归属本格的原始空格可保留。
pub(super) fn restore(r: Region, c: &mut Candidate, body: Option<usize>) -> Choice<()> {
    let chars = r
        .page
        .geometry
        .chars
        .iter()
        .map(|ch| (ch.char_idx, ch))
        .collect::<BTreeMap<_, _>>();
    let visible = chars
        .iter()
        .filter(|(_, v)| !v.text.trim_matches(ucd::is_space).is_empty())
        .map(|(&i, _)| i)
        .collect::<Vec<_>>();
    for cell in c
        .cells
        .iter_mut()
        .filter(|v| body.is_some() || v.colspan == c.cols)
    {
        let ids = cell
            .source_char_indices
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        let Some((&lo, &hi)) = ids.first().zip(ids.last()) else {
            if body.is_some() {
                cell.content.clear();
                continue;
            }
            return Err("group_text_integrity");
        };
        let selected = chars
            .range(lo..=hi)
            .filter_map(|(&id, &v)| {
                if ids.contains(&id) {
                    return Some(v.clone());
                }
                if v.text.is_empty() || !v.text.chars().all(ucd::is_space) {
                    return None;
                }
                let p = visible.partition_point(|&i| i < id);
                (p > 0
                    && p < visible.len()
                    && ids.contains(&visible[p - 1])
                    && ids.contains(&visible[p]))
                .then(|| v.clone())
            })
            .collect::<Vec<_>>();
        let projected = project_pdf_spatial_text(&selected, r.bbox, r.angle, false, true);
        let content = projected
            .split(ucd::is_space)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if body.is_none_or(|first| cell.row >= first)
            && content
                .chars()
                .filter(|&c| !ucd::is_space(c))
                .ne(cell.content.chars().filter(|&c| !ucd::is_space(c)))
        {
            return Err(if body.is_some() {
                "body_text_integrity"
            } else {
                "group_text_integrity"
            });
        }
        cell.content = content;
    }
    Ok(())
}
