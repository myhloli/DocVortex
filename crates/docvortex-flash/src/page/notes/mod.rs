//! 图注、侧栏与页脚注的页面几何证据。所有方向判断先转正，图表归属用回原页坐标。
use super::*;
use geo::axis_overlap;
use lines::{Row, lanes::Lane, merge::intersects};
use regions::rules::{Rule, axes};
use std::borrow::Cow;
pub(crate) mod groups;
pub(crate) mod lanes;
type Ids = BTreeSet<i64>;
/// 获取页面宽度方向上的跨度。
fn width(b: Box4) -> f64 {
    b[2] - b[0]
}
/// 获取页面高度方向上的跨度。
fn height(b: Box4) -> f64 {
    b[3] - b[1]
}
/// 取横向中心。
fn cx(b: Box4) -> f64 {
    geo::center(b)[0]
}
/// 取纵向中心。
fn cy(b: Box4) -> f64 {
    geo::center(b)[1]
}
/// 按转正后的坐标和来源编号排序。
fn sort(rows: &mut [Row]) {
    rows.sort_by(|a, b| {
        a.b[1]
            .total_cmp(&b.b[1])
            .then_with(|| a.b[0].total_cmp(&b.b[0]))
            .then(a.line.source_index.cmp(&b.line.source_index))
    })
}
/// 以可用文字行面积确定主方向，投票相同时小角度优先。
fn support(lines: &[Item], size: Size) -> BTreeMap<i32, f64> {
    let mut values = BTreeMap::new();
    for l in lines.iter().filter(|l| l.semantic_type.is_none()) {
        let b = l.local(size);
        *values.entry(l.angle).or_default() += width(b).max(0.1) * l.height(b)
    }
    values
}
/// 仅当水平文字占绝大多数时，把贴近页边的细长竖排识别为侧栏。
pub(crate) fn aside(lines: &mut [Item], size: Size) {
    let [w, h] = size;
    if w <= 0.
        || h <= 0.
        || lines
            .iter()
            .filter(|l| l.semantic_type.is_none() && l.angle == 0)
            .count()
            < 4
    {
        return;
    }
    let values = support(lines, size);
    let total = exact_mean(&values.values().copied().collect::<Vec<_>>()) * values.len() as f64;
    if total <= 0. || values.get(&0).copied().unwrap_or_default() / total < 0.8 {
        return;
    }
    let ids = lines
        .iter()
        .filter_map(|l| {
            let b = l.bbox;
            (l.semantic_type.is_none()
                && matches!(l.angle, 90 | 270)
                && width(b) <= 0.08 * w
                && height(b) >= 0.15 * h
                && (b[2] <= 0.12 * w || b[0] >= 0.88 * w))
                .then_some(l.source_index)
        })
        .collect::<Ids>();
    set_role(lines, &ids, "aside_text")
}
/// 仅对尚未认领的行写入当前语义。
fn set_role(lines: &mut [Item], ids: &Ids, role: &str) {
    for l in lines {
        if l.semantic_type.is_none() && ids.contains(&l.source_index) {
            l.semantic_type = Some(role.into())
        }
    }
}
/// 不持有 PDFium 资源的转正视图；确认表格内的横线复用于图下注释和脚注检查。
struct View<'a> {
    angle: i32,
    size: Size,
    rows: Vec<Row<'a>>,
    axes: Vec<Rule>,
    table: Vec<Rule>,
}
impl<'a> View<'a> {
    /// 先找主方向，再提取当前剩余文字及与该方向对应的水平线。
    fn new(
        lines: &'a [Item],
        size: Size,
        tables: &[Box4],
        drawings: &[PdfDrawingLine],
    ) -> Option<Self> {
        let angle = support(lines, size)
            .into_iter()
            .min_by(|a, b| b.1.total_cmp(&a.1))?
            .0;
        Self::at(lines, size, tables, drawings, angle)
    }
    /// 按明确的页码或正文方向构建坐标视图，已确认表格的断线不能充当页眉分隔线。
    fn at(
        lines: &'a [Item],
        size: Size,
        tables: &[Box4],
        drawings: &[PdfDrawingLine],
        angle: i32,
    ) -> Option<Self> {
        let local = if matches!(angle, 90 | 270) {
            [size[1], size[0]]
        } else {
            size
        };
        if local[0] <= 0. || local[1] <= 0. {
            return None;
        }
        let axes = axes(drawings, size, angle)
            .into_iter()
            .filter(|r| r.orientation == Orientation::Horizontal)
            .collect::<Vec<_>>();
        let table = axes
            .iter()
            .copied()
            .filter(|r| {
                tables
                    .iter()
                    .any(|&b| intersects(expand(r.original_bbox, r.width.max(0.5)), b))
            })
            .collect();
        let rows = lines
            .iter()
            .enumerate()
            .filter(|(_, l)| l.angle == angle && l.semantic_type.is_none())
            .map(|(i, l)| Row::at(i, l, size))
            .collect();
        Some(Self {
            angle,
            size: local,
            rows,
            axes,
            table,
        })
    }
    /// 同高、接近已确认表格横线的短段也作为表格线，避免被重复解释。
    fn table_line(&self, r: Rule) -> bool {
        self.table.iter().any(|v| {
            (r.y() - v.y()).abs() <= 1f64.max(r.width).max(v.width)
                && (r.bbox[0] - v.bbox[2]).max(v.bbox[0] - r.bbox[2]) <= 0.04 * self.size[0]
        })
    }
}
/// 在图片下方第一条符合长度和位置的横线下收集缩小的文字，遇到较大间隔就结束。
fn under(rows: &[Row], b: Box4, em: f64, h: f64) -> Ids {
    let fits = |r: &Row| r.b[0] >= b[0] - 0.5 * em && r.b[2] <= b[2] + 0.5 * em;
    let Some(&first) = rows.iter().find(|r| {
        fits(r)
            && r.h <= 0.9 * em
            && (-0.25 * em..=(0.025 * h).max(2. * em)).contains(&(r.b[1] - b[3]))
    }) else {
        return Ids::new();
    };
    let mut ids = Ids::from([first.line.source_index]);
    let mut last = first;
    for &v in rows {
        if v.i == first.i || v.b[1] < first.b[1] || !fits(&v) || v.h > 0.95 * em {
            continue;
        }
        if last.gap(v) > (1.25 * first.h).max(0.01 * h) {
            break;
        }
        ids.insert(v.line.source_index);
        last = v
    }
    ids
}
/// 图件并排时，从整个视觉行的最低处开始查找分隔线，允许使用文档级正文高度。
pub(crate) fn image(
    lines: &mut [Item],
    images: &[Box4],
    tables: &[Box4],
    drawings: &[PdfDrawingLine],
    size: Size,
    reference: Option<f64>,
) {
    if images.is_empty() || drawings.is_empty() {
        return;
    }
    let Some(mut view) = View::new(lines, size, tables, drawings) else {
        return;
    };
    let [w, h] = view.size;
    sort(&mut view.rows);
    let em = reference
        .filter(|&v| v > 0.)
        .unwrap_or_else(|| {
            let body = view
                .rows
                .iter()
                .filter(|r| r.width() >= 0.2 * w)
                .map(|r| r.h)
                .collect::<Vec<_>>();
            if body.is_empty() {
                median(view.rows.iter().map(|r| r.h).collect())
            } else {
                median(body)
            }
        })
        .max(0.1);
    let images = images
        .iter()
        .map(|&b| geo::rotate(b, size, view.angle))
        .collect::<Vec<_>>();
    let mut matched = Ids::new();
    for &b in &images {
        let iw = width(b).max(0.1);
        let Some(bottom) = images
            .iter()
            .filter(|&&r| axis_overlap(b, r, 1, true) >= 0.5)
            .map(|r| r[3])
            .reduce(f64::max)
        else {
            continue;
        };
        let rule = view
            .axes
            .iter()
            .filter(|&&r| {
                let v = r.bbox;
                (0.75 * iw..=1.3 * iw).contains(&width(v))
                    && axis_overlap(v, b, 0, false) >= 0.85 * iw
                    && (0.0..=(0.01 * h).max(0.75 * em)).contains(&(v[1] - bottom))
                    && !view.table_line(r)
            })
            .min_by(|a, b| a.bbox[1].total_cmp(&b.bbox[1]));
        if let Some(r) = rule {
            matched.extend(under(&view.rows, r.bbox, em, h))
        }
    }
    set_role(lines, &matched, "footnote")
}

type Grouped<'a> = Vec<(Cow<'a, Item>, Box4)>;
/// 在主方向下把同一基线上紧邻的编号和正文临时合并，保留所有原件用于最终分组。
fn visual_rows<'a>(mut rows: Vec<Row<'a>>) -> (Grouped<'a>, HashMap<i64, Ids>) {
    rows.sort_by(|a, b| {
        cy(a.b)
            .total_cmp(&cy(b.b))
            .then_with(|| a.b[0].total_cmp(&b.b[0]))
    });
    let mut groups: Vec<(Box4, Vec<Row>)> = vec![];
    'lines: for r in rows {
        for (b, g) in groups.iter_mut().rev() {
            let h = r.h.min(median(g.iter().map(|v| v.h).collect()));
            let d = cy(r.b) - cy(*b);
            if d > 2. * h {
                break;
            }
            if d.abs() <= 0.4 * h
                && axis_overlap(r.b, *b, 1, true) >= 0.6
                && (r.b[0] - b[2]).abs().min((b[0] - r.b[2]).abs()) <= 0.75 * h
            {
                g.push(r);
                *b = geo::union_pair(*b, r.b);
                continue 'lines;
            }
        }
        groups.push((r.b, vec![r]))
    }
    let mut members = HashMap::new();
    let mut result = vec![];
    for (b, group) in groups {
        let first = group
            .iter()
            .map(|r| r.line)
            .min_by_key(|l| l.source_index)
            .unwrap();
        members.insert(
            first.source_index,
            group.iter().map(|r| r.line.source_index).collect(),
        );
        if group.len() == 1 {
            result.push((Cow::Borrowed(first), b));
            continue;
        }
        let h = median(group.iter().map(|r| r.h).collect());
        let merged = Item {
            bbox: union(group.iter().map(|r| r.line.bbox)).unwrap(),
            effective_height: h,
            em_height: h,
            ..first.clone()
        };
        result.push((Cow::Owned(merged), b));
    }
    (result, members)
}
/// 横线上下都有居中的相近宽度字符时更符合分式，排除该短线。
fn fraction(b: Box4, ink: &[Box4], em: f64) -> bool {
    let w = width(b);
    let mut up = false;
    let mut down = false;
    for &r in ink {
        if !(0.4 * w..=w + em).contains(&width(r))
            || axis_overlap(r, b, 0, true) < 0.8
            || (cx(r) - cx(b)).abs() > 0.15 * w
        {
            continue;
        }
        up |= (0.0..=em).contains(&(cy(b) - r[3]));
        down |= (0.0..=em).contains(&(r[1] - cy(b)));
        if up && down {
            return true;
        }
    }
    false
}
/// 把页下分隔线和局部栏逐一配对，通栏线额外检查整条横向投影走廊。
fn ruled(view: &View, rows: &[Row], ink: &[Box4], images: &[Box4], em: f64) -> Vec<Ids> {
    let [w, h] = view.size;
    let lanes = lines::lanes::infer(rows, w, em, false);
    let mut groups = vec![];
    for &rule in &view.axes {
        let b = rule.bbox;
        if cy(b) < 0.55 * h
            || width(b) < 0.25 * w && fraction(b, ink, em)
            || view.table_line(rule)
            || images
                .iter()
                .any(|&v| intersects(expand(rule.original_bbox, rule.width.max(0.5)), v))
        {
            continue;
        }
        let more = (width(b) >= 0.7 * w).then(|| Lane {
            left: b[0],
            right: b[2],
            span: false,
            rows: rows
                .iter()
                .copied()
                .filter(|r| r.b[0] >= b[0] - 0.25 * em && r.b[2] <= b[2] + 0.25 * em)
                .collect(),
        });
        let lower = view
            .axes
            .iter()
            .map(|v| v.bbox)
            .filter(|&v| {
                width(v) >= (4. * em).max(0.04 * w)
                    && v[1] - b[3] > 0.5 * em
                    && axis_overlap(b, v, 0, true) >= 0.8
            })
            .map(|r| r[1])
            .reduce(f64::min);
        let mut ids = Ids::new();
        for lane in lanes.iter().chain(more.as_ref()) {
            ids.extend(lanes::members(
                lane,
                b,
                view.size,
                em,
                lanes::reference(lane, &lanes, em),
                true,
                lower,
            ))
        }
        if !ids.is_empty() {
            groups.push(ids)
        }
    }
    groups
}
/// 组合有线、无线和图表引用三路脚注，输出组内全部来源行。
pub(crate) fn classify(
    lines: &mut [Item],
    tables: &[Box4],
    drawings: &[PdfDrawingLine],
    size: Size,
    images: &[Box4],
    refs: &[Item],
) -> Vec<Ids> {
    let Some(mut view) = View::new(lines, size, tables, drawings) else {
        return vec![];
    };
    let ink = view
        .rows
        .iter()
        .map(|r| geo::rotate(r.line.ink(), size, view.angle))
        .collect::<Vec<_>>();
    let (grouped, members) = visual_rows(std::mem::take(&mut view.rows));
    let rows = grouped
        .iter()
        .enumerate()
        .map(|(i, (line, b))| Row {
            line,
            b: *b,
            h: line.height(*b),
            i,
        })
        .collect::<Vec<_>>();
    let em = median(rows.iter().map(|r| r.h).collect());
    let mut ordered = rows.clone();
    ordered.sort_by(|a, b| {
        a.b[1]
            .total_cmp(&b.b[1])
            .then_with(|| a.b[0].total_cmp(&b.b[0]))
    });
    let mut candidates = groups::numbered(&ordered, view.size);
    if !images.is_empty() {
        candidates.extend(groups::chart(&ordered, images, refs, lines, view.size))
    }
    candidates.extend(ruled(&view, &rows, &ink, images, em));
    let result = groups::merged(candidates, &rows, em)
        .into_iter()
        .map(|ids| {
            ids.into_iter()
                .flat_map(|i| members[&i].iter().copied())
                .collect::<Ids>()
        })
        .collect::<Vec<_>>();
    let all = result.iter().flatten().copied().collect();
    drop(grouped);
    set_role(lines, &all, "page_footnote");
    result
}
pub(crate) mod document;
