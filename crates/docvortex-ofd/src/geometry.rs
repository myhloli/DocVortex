//! 场景始终以毫米表示，向模型输出时才裁剪及归一化。
pub(crate) use docvortex_core::geometry::{area, center, nonempty, union_pair};
pub(crate) use docvortex_core::ofd_text_geometry::{BBox, Matrix, Point, apply, compose};
pub(crate) const ID: Matrix = [1., 0., 0., 1., 0., 0.];

/// 解析空白或逗号分隔的定长有限数字组。
pub(crate) fn numbers<const N: usize>(s: &str) -> Option<[f64; N]> {
    let mut it = s
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|v| !v.is_empty());
    let mut buf = [0.; N];
    for x in &mut buf {
        *x = it.next()?.parse::<f64>().ok().filter(|v| v.is_finite())?;
    }
    it.next().is_none().then_some(buf)
}
/// OFD 的矩形由左上角、宽高而非两个角声明。
pub(crate) fn rect(s: &str) -> Option<BBox> {
    let [x, y, w, h] = numbers(s)?;
    (w > 0. && h > 0.).then_some([x, y, x + w, y + h])
}
/// 缺失或无效矩阵按默认单位矩阵处理，矢量绘制另有严格入口。
pub(crate) fn matrix(s: &str) -> Matrix {
    numbers(s).unwrap_or(ID)
}
/// 以对象边界的左上角为原点。
pub(crate) fn translation(b: BBox) -> Matrix {
    [1., 0., 0., 1., b[0], b[1]]
}
/// 正角在向下的页面坐标中为顺时针。
pub(crate) fn rotate(angle: f64) -> Matrix {
    let a = angle.to_radians();
    [a.cos(), a.sin(), -a.sin(), a.cos(), 0., 0.]
}
/// 取轴方向，约定角度为非负。
pub(crate) fn angle(m: Matrix) -> f64 {
    m[1].atan2(m[0]).to_degrees().rem_euclid(360.)
}
/// 仅在五度内吸附至最近的正交角，其余保留最接近的整数。
pub(crate) fn canonical(a: f64) -> i32 {
    let a = a.rem_euclid(360.);
    let q = (a / 90.).round() * 90.;
    (if (a - q).abs() <= 5. {
        q
    } else {
        a.round_ties_even()
    }) as i32
        % 360
}
/// 变换四角，拒绝浮点溢出或退化的边界。
pub(crate) fn transform([x, y, r, b]: BBox, m: Matrix) -> Option<BBox> {
    let points = [[x, y], [r, y], [r, b], [x, b]].map(|p| apply(m, p));
    if points.iter().flatten().any(|x| !x.is_finite()) {
        return None;
    }
    points
        .into_iter()
        .map(|[x, y]| [x, y, x, y])
        .reduce(union_pair)
        .filter(|b| nonempty(*b))
}
/// 仅接受正面积重叠的区域。
pub(crate) fn intersect(a: BBox, b: BBox) -> Option<BBox> {
    let clipped = docvortex_core::geometry::intersection(a, b);
    nonempty(clipped).then_some(clipped)
}
/// 使用十进制最近偶数舍入以复现旧协议的三位小数。
pub(crate) fn normalize(b: BBox, page: BBox) -> Option<BBox> {
    let c = intersect(b, page)?;
    let out = std::array::from_fn(|i| {
        let k = i % 2;
        let v = (c[i] - page[k]) / (page[k + 2] - page[k]);
        format!("{v:.3}").parse::<f64>().unwrap().clamp(0., 1.)
    });
    nonempty(out).then_some(out)
}
