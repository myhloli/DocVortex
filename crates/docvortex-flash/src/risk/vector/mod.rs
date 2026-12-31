//! 矢量冲突只在模型内容无法充分解释页面时复核。绘图与文字使用同页 PDF 点坐标。
use super::*;
use indexmap::IndexMap;
mod charts;
mod edges;
mod matrix;
mod ruled;
type Paths<'a> = [&'a PdfPathInfo];
struct Object<'a> {
    p: &'a Block<'a>,
    t: Cow<'a, str>,
}
impl<'a> std::ops::Deref for Object<'a> {
    type Target = Block<'a>;
    /// 原始成员及几何均从投影块借用，行内内容只展开一次。
    fn deref(&self) -> &Self::Target {
        self.p
    }
}
/// 带连续空白和换行的文字投影可能说明表体还在图像之外继续。
fn fields(t: &str) -> bool {
    t.contains('\n') && re!(r"\S {2,}\S").is_match(t)
}
/// 页面覆盖面积低、短块密集或有表格型图像时才需要矢量复核。
pub(super) fn wants(bs: &[Block]) -> bool {
    let mut valid = bs.iter().filter(|p| p.valid);
    table::grid::sum(
        valid
            .clone()
            .filter(|p| !matches!(p.k, "header" | "footer" | "page_number"))
            .map(|p| geo::area(p.b)),
    ) < 0.46
        || valid
            .clone()
            .filter(|p| matches!(p.k, "text" | "paragraph_title") && geo::area(p.b) < 0.01)
            .take(9)
            .count()
            >= 9
        || valid.any(|p| p.k == "image" && fields(&p.plain()))
}
/// 可承接矢量内容的原生对象。
fn owner(k: &str) -> bool {
    matches!(
        k,
        "image" | "chart" | "table" | "equation" | "code" | "algorithm"
    )
}
/// 排除透明度，计算填色的三个颜色通道之间的最大跨度。
fn chroma([r, g, b, _]: [u32; 4]) -> u32 {
    r.max(g).max(b) - r.min(g).min(b)
}
/// 点坐标按十进制语义舍入后显示，保留浮点类型。
fn tenths(b: Box4) -> String {
    tuple(b.map(|x| round(x, 1)))
}
/// 可见路径按来源顺序检查截表、符号矩阵、坐标图、连接图与斜线链。
pub(super) fn conflict(
    bs: &[Block],
    size: Size,
    g: &Vectors,
    reader: &dyn Evidence,
) -> Result<Option<(&'static str, String)>> {
    let objects = bs
        .iter()
        .filter(|p| p.valid)
        .map(|p| Object { p, t: p.plain() })
        .collect::<Vec<_>>();
    if let Some(s) = ruled::fragmented(&objects, size, &g.drawing_lines, reader)
        .or_else(|| ruled::partial(&objects, size, &g.drawing_lines))
    {
        return Ok(Some(("table_structure", s)));
    }
    let lines = |o| {
        g.drawing_lines
            .iter()
            .filter(|l| l.orientation == o)
            .map(|l| l.bbox)
            .collect::<Vec<_>>()
    };
    let horizontal = lines(Orientation::Horizontal);
    if let Some(s) = image::absorbed(bs, size, &horizontal, reader)? {
        return Ok(Some(("absorbed_table_and_prose", s)));
    }
    let paths = g
        .path_infos
        .iter()
        .filter(|p| p.fill_visible || p.stroke_visible)
        .collect::<Vec<_>>();
    if paths.len() < 3 {
        return Ok(None);
    }
    let vertical = lines(Orientation::Vertical);
    if let Some(s) = edges::detect(bs, &objects, size, &horizontal, &vertical, &paths) {
        return Ok(Some(("table_structure", s)));
    }
    if let Some(s) = matrix::detect(&objects, size, &paths) {
        return Ok(Some(("fragmented_symbol_matrix", s)));
    }
    if let Some(hit) = charts::detect(&objects, size, &horizontal, &vertical, &paths, reader) {
        return Ok(Some(hit));
    }
    Ok(charts::chains(&objects, size, &paths).map(|s| ("unowned_bond_chains", s)))
}
