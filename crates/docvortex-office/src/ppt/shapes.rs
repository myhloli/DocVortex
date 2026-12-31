//! 嵌套绘图坐标、表格恢复和页面视觉对象排序。
use super::*;
use crate::ole::{MAX_GRID_SLOTS, MAX_RECORD_DEPTH};
use std::fmt::Write;
use text::{Content, Context};

#[derive(Clone, Copy)]
struct Space {
    coord: BBox,
    absolute: BBox,
}
impl Space {
    /// 从组内坐标系线性映射到幻灯片绝对坐标系。
    fn map(self, r: BBox) -> BBox {
        std::array::from_fn(|i| {
            let axis = i % 2;
            let scale = (self.absolute[axis + 2] - self.absolute[axis])
                / (self.coord[axis + 2] - self.coord[axis]).max(1.);
            self.absolute[axis] + (r[i] - self.coord[axis]) * scale
        })
    }
}
/// 直接锚点的纵坐标在前，组锚点和子锚点的横坐标在前。
fn rect(record: &Record<'_>) -> Option<BBox> {
    let d = record.data;
    match record.kind {
        0xf010 if d.len() >= 8 => Some([2, 0, 4, 6].map(|i| f64::from(d.i16_le(i).unwrap()))),
        0xf00f | 0xf009 if d.len() >= 16 => {
            Some([0, 4, 8, 12].map(|i| f64::from(d.i32_le(i).unwrap())))
        }
        _ => None,
    }
}
/// 组首形状声明局部范围，损坏范围沿用父空间。
fn group_space(items: &[Record<'_>], parent: Option<Space>) -> Option<Space> {
    let coord = items.iter().filter(|v| v.kind == 0xf009).find_map(rect)?;
    if coord[2] <= coord[0] || coord[3] <= coord[1] {
        return None;
    }
    let raw = rect(items.iter().find(|v| matches!(v.kind, 0xf010 | 0xf00f))?)?;
    Some(Space {
        coord,
        absolute: parent.map_or(raw, |p| p.map(raw)),
    })
}
/// 无父空间时仅为超出普通坐标范围的 EMU 锚点换算单位。
fn bounds(items: &[Record<'_>], space: Option<Space>) -> Option<BBox> {
    if let Some(r) = items.iter().filter(|v| v.kind == 0xf010).find_map(rect) {
        return Some(r);
    }
    let r = items.iter().filter(|v| v.kind == 0xf00f).find_map(rect)?;
    Some(if let Some(s) = space {
        s.map(r)
    } else if r.iter().any(|x| x.abs() > 100000.) {
        r.map(|v| v * 576. / 914400.)
    } else {
        r
    })
}
/// 同一属性可被第三属性表覆盖。
fn property(items: &[Record<'_>], id: u16) -> Option<u32> {
    items
        .iter()
        .filter(|v| matches!(v.kind, 0xf00b | 0xf122))
        .flat_map(|v| v.props())
        .filter_map(|(k, v)| (k & 0x3fff == id).then_some(v))
        .last()
}
struct Shape<'a> {
    record: Record<'a>,
    kind: u16,
    bbox: BBox,
    background: bool,
    placeholder: bool,
    object: Option<u32>,
    picture: Option<u32>,
}
impl<'a> Shape<'a> {
    /// 解析可定位的形状与附属数据。占位标记、对象引用可能藏在无容器标志的记录内。
    fn read(r: Record<'a>, space: Option<Space>, b: &mut Budget) -> Result<Option<Self>> {
        let items = children(r, b)?;
        let Some(bbox) = bounds(&items, space)
            .filter(|r| r[2] > r[0] && r[3] > r[1] && r.iter().all(|v| v.is_finite()))
        else {
            return Ok(None);
        };
        let kind = items
            .iter()
            .find(|r| r.kind == 0xf00a)
            .map_or(0, |v| v.instance);
        let background = items
            .iter()
            .find(|r| r.kind == 0xf00a && r.data.len() >= 8)
            .is_some_and(|v| v.data.le32(4).unwrap() & 1024 != 0);
        let picture = property(&items, 260);
        let mut object = None;
        let mut placeholder = false;
        for item in items.iter().filter(|item| item.kind == 0xf011) {
            let mut nodes = if item.version == 15 {
                Records::ppt(*item)
            } else {
                Records::new(item.data)
            };
            while let Some(node) = nodes.next(b)? {
                if node.kind == 3011 {
                    placeholder = true
                }
                if node.kind == 3009 && object.is_none() {
                    object = node.data.le32(0).filter(|n| *n > 0)
                }
            }
        }
        Ok(Some(Self {
            record: r,
            kind,
            bbox,
            background,
            object,
            picture,
            placeholder,
        }))
    }
}
struct Group {
    members: Vec<usize>,
    order: usize,
    authoritative: bool,
}
#[derive(Default)]
struct Collection<'a> {
    shapes: Vec<Shape<'a>>,
    groups: Vec<Group>,
}
impl<'a> Collection<'a> {
    /// 每个形状只归入最近的组，以遍历序号作为稳定身份，避免局部记录偏移冲突。
    fn walk(
        &mut self,
        r: Record<'a>,
        space: Option<Space>,
        group: Option<usize>,
        b: &mut Budget,
        depth: usize,
    ) -> Result<()> {
        if depth > MAX_RECORD_DEPTH {
            return Err(over(format!(
                "record nesting exceeds max_record_depth={MAX_RECORD_DEPTH}"
            )));
        }
        if r.kind == 0xf004 {
            if let Some(shape) = Shape::read(r, space, b)? {
                if let Some(g) = group {
                    self.groups[g].members.push(self.shapes.len())
                }
                self.shapes.push(shape)
            }
        } else if r.version == 15 {
            let nodes = children(r, b)?;
            if r.kind == 0xf003
                && let Some((header, rest)) = nodes.split_first()
            {
                let props = children(*header, b)?;
                let space = group_space(&props, space).or(space);
                let id = self.groups.len();
                self.groups.push(Group {
                    members: vec![],
                    order: self.shapes.len(),
                    authoritative: property(&props, 927).unwrap_or(0) & 1 != 0,
                });
                for &node in rest {
                    self.walk(node, space, Some(id), b, depth + 1)?
                }
            } else {
                for node in nodes {
                    self.walk(node, space, group, b, depth + 1)?
                }
            }
        }
        Ok(())
    }
}
/// 将绘图线条细小的尺寸误差聚合为按升序排列的网格边界。
fn cluster(mut values: Vec<f64>) -> Vec<f64> {
    values.sort_by(f64::total_cmp);
    let mut result = vec![];
    let mut sum = 0f64;
    let mut n = 0;
    for value in values {
        if n > 0 && (value - sum / n as f64).abs() > 8. {
            result.push(sum / n as f64);
            sum = 0.;
            n = 0
        }
        sum += value;
        n += 1
    }
    if n > 0 {
        result.push(sum / n as f64)
    }
    result
}
/// 选取最近的网格边界，距离相同时取前者。
fn boundary(axis: &[f64], value: f64) -> Option<usize> {
    let i = axis.partition_point(|v| *v < value);
    let nearest = if i == axis.len() || i > 0 && value - axis[i - 1] <= axis[i] - value {
        i - 1
    } else {
        i
    };
    ((axis[nearest] - value).abs() <= 16.).then_some(nearest)
}
/// 完整且无重叠的矩形覆盖才转为表格，合并单元格只在左上角输出一次。
fn grid(cells: Vec<(BBox, String)>, xs: Vec<f64>, ys: Vec<f64>) -> Option<(BBox, Value)> {
    if cells.len() < 4 {
        return None;
    }
    let x = cluster(xs);
    let y = cluster(ys);
    let rows = y.len().checked_sub(1)?;
    let cols = x.len().checked_sub(1)?;
    if rows < 2 || cols < 2 || rows.saturating_mul(cols) > MAX_GRID_SLOTS {
        return None;
    }
    let mut covered = vec![false; rows * cols];
    let mut origins = HashMap::new();
    for ([l, t, r, b], body) in cells {
        let (x0, x1, y0, y1) = (
            boundary(&x, l)?,
            boundary(&x, r)?,
            boundary(&y, t)?,
            boundary(&y, b)?,
        );
        if x0 >= x1 || y0 >= y1 {
            return None;
        }
        for row in y0..y1 {
            for col in x0..x1 {
                if std::mem::replace(&mut covered[row * cols + col], true) {
                    return None;
                }
            }
        }
        origins.insert((y0, x0), (y1 - y0, x1 - x0, body));
    }
    if !covered.into_iter().all(|b| b) {
        return None;
    }
    let mut html = String::from("<table border=\"1\">");
    for r in 0..rows {
        html.push_str("<tr>");
        for c in 0..cols {
            if let Some((h, w, body)) = origins.get(&(r, c)) {
                html.push_str("<td");
                if *h > 1 {
                    write!(html, " rowspan=\"{h}\"").unwrap()
                }
                if *w > 1 {
                    write!(html, " colspan=\"{w}\"").unwrap()
                }
                write!(html, ">{body}</td>").unwrap();
            }
        }
        html.push_str("</tr>")
    }
    html.push_str("</table>");
    Some((
        [x[0], y[0], x[cols], y[rows]],
        json!({"type":"table","content":html}),
    ))
}
/// 线条只提供边界，矩形形状才提供数据，不吞掉无法构成完整表格的文本。
fn table(
    group: &Group,
    shapes: &[Shape<'_>],
    ctx: &Context<'_>,
    b: &mut Budget,
) -> Result<Option<(BBox, Value)>> {
    let (mut xs, mut ys, mut cells) = (vec![], vec![], vec![]);
    for &i in &group.members {
        let v = &shapes[i];
        let [left, top, right, bottom] = v.bbox;
        let w = right - left;
        let h = bottom - top;
        if matches!(v.kind, 20 | 32..=40) || w <= 2. || h <= 2. {
            if w <= 2. {
                xs.extend([left, right])
            }
            if h <= 2. {
                ys.extend([top, bottom])
            }
        } else if v.kind == 1 {
            cells.push((
                v.bbox,
                ctx.shape(v.record, b)?
                    .map_or_else(String::new, |c| c.html()),
            ));
            xs.extend([left, right]);
            ys.extend([top, bottom]);
        }
    }
    Ok(grid(cells, xs, ys))
}
/// 备注优先从带锚点的形状取文字，没有时再检查整份记录，过滤母版星号。
pub fn notes(r: Record<'_>, ctx: &Context<'_>, b: &mut Budget) -> Result<Vec<Value>> {
    let mut tree = Collection::default();
    tree.walk(r, None, None, b, 0)?;
    let mut paragraphs = vec![];
    for shape in tree.shapes {
        if let Some(c) = ctx.shape(shape.record, b)? {
            paragraphs.extend(
                c.paragraphs
                    .into_iter()
                    .filter(|p| !matches!(p.plain().trim(), "" | "*")),
            )
        }
    }
    if paragraphs.is_empty() {
        for c in text::contents(&descendants(r, b)?, ctx.master, ctx.links, b)? {
            paragraphs.extend(
                c.paragraphs
                    .into_iter()
                    .filter(|p| !matches!(p.plain().trim(), "" | "*")),
            )
        }
    }
    Ok(paragraphs
        .iter()
        .map(|p| p.spans())
        .filter(|v| !v.is_empty())
        .map(|content| json!({"type":"page_footnote","content":content}))
        .collect())
}
/// 单页恢复路径和无定位文本均使用原有的虚拟纵向间距。
pub fn plain(items: Vec<Content>, width: f64) -> Vec<(Option<BBox>, Vec<Value>)> {
    items
        .into_iter()
        .enumerate()
        .filter(|(_, c)| !c.paragraphs.is_empty())
        .map(|(i, c)| {
            let delta = i as f64 * 432.;
            (
                Some([288., 288. + delta, (width - 288.).max(576.), 576. + delta]),
                c.blocks(false),
            )
        })
        .collect()
}
/// 使用表格、原生图表、公式、文字和图片的优先级，再统一按页面几何排序。
pub fn page(
    slide: Record<'_>,
    ctx: &Context<'_>,
    res: &Assets,
    size: [f64; 2],
    b: &mut Budget,
) -> Result<Vec<Value>> {
    let mut tree = Collection::default();
    tree.walk(slide, None, None, b, 0)?;
    tree.groups.sort_by_key(|g| (!g.authoritative, g.order));
    let mut used = HashSet::new();
    let mut groups = vec![];
    for g in tree.groups {
        if let Some((bbox, table)) = table(&g, &tree.shapes, ctx, b)? {
            groups.push((Some(bbox), vec![table]));
            used.extend(g.members)
        }
    }
    let mut small = vec![];
    let mut text_seen = false;
    let mut has_text = false;
    let [width, height] = size;
    for (i, shape) in tree.shapes.into_iter().enumerate() {
        if used.contains(&i) || shape.background {
            continue;
        }
        let pos = Some(shape.bbox);
        let [left, top, right, bottom] = shape.bbox;
        let pic = shape.picture.and_then(|id| res.pictures.get(&id));
        if let Some(id) = shape.object {
            if let Some(content) = res.charts.get(&id) {
                let mut block = json!({"type":"chart","content":content});
                if let Some(uri) = pic.filter(|v| v.latex.is_none()).and_then(|v| v.uri()) {
                    block["image_base64"] = Value::String(uri)
                }
                groups.push((pos, vec![block]));
                continue;
            }
            if let Some(eq) = res.equations.get(&id) {
                groups.push((pos, vec![json!({"type":"equation","content":eq})]));
                continue;
            }
        }
        if let Some(c) = ctx
            .shape(shape.record, b)?
            .filter(|c| !c.paragraphs.is_empty())
        {
            has_text = true;
            let blocks = c.blocks(!text_seen && shape.placeholder && top <= height * 0.35);
            text_seen |= !blocks.is_empty();
            groups.push((pos, blocks))
        }
        if let Some(image) = pic {
            if let Some(eq) = &image.latex {
                groups.push((pos, vec![json!({"type":"equation","content":eq})]))
            } else if let Some(uri) = image.uri() {
                let (w, h) = (right - left, bottom - top);
                let item = (pos, vec![json!({"type":"image","image_base64":uri})]);
                if w < 0.1 * width || h < 0.1 * height || w * h / (width * height) < 0.01 {
                    if groups.is_empty() {
                        small.push(item)
                    }
                } else {
                    groups.push(item)
                }
            }
        }
    }
    if !has_text {
        groups.extend(plain(
            text::contents(&descendants(slide, b)?, ctx.master, ctx.links, b)?,
            width,
        ))
    }
    if groups.is_empty() {
        groups = small
    }
    Ok(slides::arrange(groups))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// 坐标映射允许嵌套缩放，横纵比例可不相同。
    #[test]
    fn nested() {
        let outer = Space {
            coord: [10., 20., 110., 120.],
            absolute: [0., 0., 1000., 500.],
        };
        let inner = Space {
            coord: [0., 0., 100., 100.],
            absolute: outer.map([20., 30., 50., 70.]),
        };
        assert_eq!(inner.map([0., 0., 20., 50.]), [100., 50., 160., 150.])
    }
    /// 完整的偏移网格保留跨列标题，缺失或重叠时不吞掉形状。
    #[test]
    fn coverage() {
        let boxes = [
            [0., 0., 302., 100.],
            [0., 99., 100., 200.],
            [101., 101., 201., 200.],
            [200., 101., 300., 201.],
        ];
        let project = |rects: &[BBox]| {
            grid(
                rects.iter().map(|r| (*r, "x".to_string())).collect(),
                rects.iter().flat_map(|r| [r[0], r[2]]).collect(),
                rects.iter().flat_map(|r| [r[1], r[3]]).collect(),
            )
        };
        assert_eq!(
            project(&boxes).unwrap().1["content"],
            "<table border=\"1\"><tr><td colspan=\"3\">x</td></tr><tr><td>x</td><td>x</td><td>x</td></tr></table>"
        );
        let mut invalid = boxes;
        invalid[1][2] = 202.;
        assert!(project(&invalid).is_none());
        invalid[1][2] = 50.;
        assert!(project(&invalid).is_none());
    }
}
