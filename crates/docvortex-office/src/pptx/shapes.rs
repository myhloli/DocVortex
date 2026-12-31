//! 展开组合形状，并在幻灯片空间筛选过小的图像和被文字覆盖的背景。
use super::*;
use docvortex_common::geometry::{area, intersection, normalize_bbox};
#[derive(Clone, Copy)]
struct Transform {
    sx: f64,
    sy: f64,
    x: f64,
    y: f64,
}
impl Transform {
    /// 组合坐标为组内参考框相对外部大小和位置的仿射变换。
    fn child(self, n: Elem<'_>) -> Option<Self> {
        let t = n.path(&["grpSpPr", "xfrm"])?;
        let ch = t.child("chExt")?;
        let w = number(ch, "cx")?;
        let h = number(ch, "cy")?;
        let [x, y, cx, cy] = rectangle(t)?;
        if w <= 0. || h <= 0. || cx <= 0. || cy <= 0. {
            return None;
        }
        let a = cx / w;
        let b = cy / h;
        let offset = t.child("chOff")?;
        Some(Self {
            sx: a * self.sx,
            sy: b * self.sy,
            x: self.x + self.sx * (x - number(offset, "x")? * a),
            y: self.y + self.sy * (y - number(offset, "y")? * b),
        })
    }
    /// 将子级边界投射到幻灯片绝对位置。
    fn apply(self, [x, y, cx, cy]: BBox) -> Option<BBox> {
        normalize_bbox(Some([
            self.sx * x + self.x,
            self.sy * y + self.y,
            self.sx * (x + cx) + self.x,
            self.sy * (y + cy) + self.y,
        ]))
    }
}
/// 只接受有限的形状坐标。
fn number(n: Elem<'_>, name: &str) -> Option<f64> {
    n.number::<f64>(name).filter(|v| v.is_finite())
}
/// 读取原点与大小；组合变换需保留宽高形式。
fn rectangle(t: Elem<'_>) -> Option<BBox> {
    let off = t.child("off")?;
    let ext = t.child("ext")?;
    Some([
        number(off, "x")?,
        number(off, "y")?,
        number(ext, "cx")?,
        number(ext, "cy")?,
    ])
}
/// 按对应形状的非绘图属性查找占位符，不采纳嵌入对象内部的占位符。
fn placeholder<'a>(n: Elem<'a>) -> Option<Elem<'a>> {
    n.children().find_map(|v| v.path(&["nvPr", "ph"]))
}
/// 无类型的占位符采用标准对象类型。
fn role<'a>(n: Elem<'a>) -> &'a str {
    n.attr("type").unwrap_or("obj")
}
/// 占位符以索引为主，样式允许回退到类型相同的版式定义。
fn layout_shape<'a>(layout: Option<Elem<'a>>, ph: Elem<'a>) -> Option<Elem<'a>> {
    let tree = layout?.find("spTree")?;
    let mut fallback = None;
    for n in tree.children().filter(Node::is_element) {
        let Some(p) = placeholder(n) else { continue };
        if p.number::<u32>("idx").unwrap_or(0) == ph.number::<u32>("idx").unwrap_or(0) {
            return Some(n);
        }
        if role(p) == role(ph) && fallback.is_none() {
            fallback = Some(n)
        }
    }
    fallback
}
/// 由版式的占位类型选择母版对应形状，不继承无关图形。
fn master_shape<'a>(master: Option<Elem<'a>>, layout: Option<Elem<'a>>) -> Option<Elem<'a>> {
    let kind = match role(placeholder(layout?)?) {
        "title" | "ctrTitle" => "title",
        v @ ("dt" | "ftr" | "sldNum") => v,
        _ => "body",
    };
    master?
        .find("spTree")?
        .children()
        .find(|n| placeholder(*n).is_some_and(|p| role(p) == kind))
}
/// 普通形状和图表的位置属性所在层级不同。
fn transform<'a>(n: Elem<'a>) -> Option<Elem<'a>> {
    n.path(&["spPr", "xfrm"]).or_else(|| n.child("xfrm"))
}
#[derive(Clone, Copy)]
pub(super) struct Shape<'a> {
    pub n: Elem<'a>,
    pub role: Option<&'a str>,
    pub bbox: Option<BBox>,
    pub layout: Option<Elem<'a>>,
    pub style: Option<Elem<'a>>,
    pub has_text: bool,
}
/// 使用显式栈按原顺序展开嵌套组合，并解析版式和母版属性。
pub(super) fn flatten<'a>(
    root: Elem<'a>,
    layout: Option<Elem<'a>>,
    master: Option<Elem<'a>>,
) -> Vec<Shape<'a>> {
    let Some(tree) = root.find("spTree") else {
        return vec![];
    };
    let mut pending = vec![(
        tree,
        Transform {
            sx: 1.,
            sy: 1.,
            x: 0.,
            y: 0.,
        },
    )];
    let mut result = vec![];
    while let Some((n, t)) = pending.pop() {
        match n.name() {
            "grpSp" | "spTree" | "Fallback" => {
                let local = t.child(n).unwrap_or(t);
                pending.extend(
                    n.children()
                        .rev()
                        .filter(Node::is_element)
                        .map(|c| (c, local)),
                );
                continue;
            }
            "AlternateContent" => {
                if n.path(&["Choice", "contentPart"]).is_some()
                    && let Some(f) = n.child("Fallback")
                {
                    pending.push((f, t))
                } else if let Some(branch) = n.child("Choice").or_else(|| n.child("Fallback"))
                    && let Some(child) = branch.children().find(|v| {
                        matches!(v.name(), "sp" | "grpSp" | "graphicFrame" | "cxnSp" | "pic")
                    })
                {
                    // 普通兼容分支只选择第一个可解析的形状，避免重复投影备用画面。
                    pending.push((child, t))
                }
                continue;
            }
            "sp" | "pic" | "cxnSp" | "graphicFrame" => (),
            _ => continue,
        }
        let ph = placeholder(n);
        let role = ph.map(role);
        let base = ph.and_then(|p| layout_shape(layout, p));
        let parent = master_shape(master, base);
        let bbox = [Some(n), base, parent]
            .into_iter()
            .flatten()
            .find_map(|v| transform(v).and_then(rectangle))
            .and_then(|q| t.apply(q));
        let style = role.and_then(|kind| {
            master?.find("txStyles")?.child(match kind {
                "body" | "obj" => "bodyStyle",
                "title" | "ctrTitle" | "subTitle" => "titleStyle",
                _ => "otherStyle",
            })
        });
        let has_text = n.child("txBody").is_some_and(|body| {
            body.descendants()
                .any(|c| c.name() == "t" && c.text().is_some_and(|s| !s.trim().is_empty()))
        });
        result.push(Shape {
            n,
            role,
            bbox,
            layout: base,
            style,
            has_text,
        })
    }
    result
}
/// 图像内嵌公式在尺寸判定前已处理。这里只滤除小图和文字下的装饰图。
pub(super) fn skip(bbox: Option<BBox>, later: &[Shape<'_>], size: [f64; 2]) -> bool {
    let Some(b) = bbox else { return false };
    let [w, h] = size;
    if w > 0.
        && h > 0.
        && (b[2] - b[0] < w * 0.1 || b[3] - b[1] < h * 0.1 || area(b) / (w * h) < 0.01)
    {
        return true;
    }
    let rects = later
        .iter()
        .filter(|s| s.has_text)
        .filter_map(|s| normalize_bbox(Some(intersection(b, s.bbox?))))
        .collect::<Vec<_>>();
    slides::union_area(&rects) / area(b) >= 0.1
}
