//! 坐标空间和裁图边界。宽高顺序只在兼容旧图像数组的接口使用高、宽。
use docvortex_core::geometry as core;
pub use docvortex_core::geometry::{
    area, bounds, center as bbox_center, contains, intersection, nonempty, ordered, union,
};
use docvortex_schema::{BBox, DocumentError, FormatException, IntBBox, Result, invalid};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Space {
    Unit,
    Point,
    Pixel,
}
impl std::str::FromStr for Space {
    type Err = docvortex_schema::DocumentError;
    /// 识别固定的三种协议空间，拒绝未知单位。
    fn from_str(s: &str) -> Result<Self> {
        match s {
            "unit" => Ok(Self::Unit),
            "point" => Ok(Self::Point),
            "pixel" => Ok(Self::Pixel),
            _ => Err(invalid("Unknown coordinate space")),
        }
    }
}

/// 按左上、右上、右下、左下顺序返回单精度坐标。
pub fn bbox_to_quad([x, y, r, b]: BBox) -> [[f32; 2]; 4] {
    [[x, y], [r, y], [r, b], [x, b]].map(|pt| pt.map(|v| v as f32))
}
/// 保留非空且顺序正确的有限矩形。
pub fn normalize_bbox(raw: Option<BBox>) -> Option<BBox> {
    core::normalize(raw, true)
}
/// 截断到整数后归一化为四分之一圈，无法识别的角度保留原方向。
pub fn normalize_quarter_turn_angle(angle: f64) -> i32 {
    match angle.trunc().rem_euclid(360.) as i32 {
        a @ (90 | 180 | 270) => a,
        _ => 0,
    }
}
/// 将裁剪前坐标投影到旋转后的图像。
pub fn rotate_bbox(bbox: BBox, width: f64, height: f64, angle: i32) -> BBox {
    core::rotate(bbox, [width, height], angle)
}
/// 保持参考换算的除法顺序，避免在整数像素边缘多裁或少裁一列。
pub fn convert_bbox(
    bbox: Option<BBox>,
    from: Space,
    to: Space,
    page_size: [f64; 2],
    scale: f64,
    clip: bool,
) -> Option<BBox> {
    let mut b = bbox?;
    if page_size.iter().any(|&v| v <= 0.) || scale <= 0. {
        return None;
    }
    let size = |s| match s {
        Space::Unit => [1., 1.],
        Space::Point => page_size,
        Space::Pixel => page_size.map(|v| v * scale),
    };
    let (src, dest) = (size(from), size(to));
    for (i, v) in b.iter_mut().enumerate() {
        let axis = i % 2;
        *v = if from == Space::Pixel && to == Space::Point {
            *v / scale
        } else if to == Space::Unit {
            *v / src[axis]
        } else {
            *v * (dest[axis] / src[axis])
        };
        if clip {
            *v = dest[axis].min(*v).max(0.);
        }
    }
    core::normalize(Some(b), false)
}
/// 兼容一维矩形、展平四边形和二维点集的三种输入。
#[derive(Clone, Copy)]
pub enum BoxInput<'a> {
    Rectangle(BBox),
    Flat(&'a [f64]),
    Points(&'a [[f64; 2]]),
}
impl<'a> From<BBox> for BoxInput<'a> {
    /// 固定四元组默认为按左上右下给出的矩形。
    fn from(value: BBox) -> Self {
        Self::Rectangle(value)
    }
}
/// 按左上、右下的顺序向外取整，保留无效数值和无穷大的不同异常。模型裁片加边前仍允许零宽高。
pub fn pixel_bounds([x, y, r, b]: BBox) -> Result<IntBBox> {
    for v in [x, y, r, b] {
        if v.is_nan() {
            return Err(invalid("cannot convert float NaN to integer"));
        }
        if v.is_infinite() {
            return Err(DocumentError::format(
                FormatException::OverflowError,
                "cannot convert float infinity to integer",
            ));
        }
    }
    Ok([
        x.floor() as i64,
        y.floor() as i64,
        r.ceil() as i64,
        b.ceil() as i64,
    ])
}

/// 向外取整后按图像大小（高、宽）裁剪。无交集或无有效形状返回空值，非有限坐标传播取整错误。
pub fn normalize_to_int_bbox<'a>(
    raw: impl Into<BoxInput<'a>>,
    image_size: Option<[usize; 2]>,
) -> Result<Option<IntBBox>> {
    let mut b = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut add = |i: usize, v: f64| {
        // 与数组最值相同，任一点含 NaN 时整个坐标轴的上下界都无效。
        if v.is_nan() {
            b[i] = v;
            b[i + 2] = v;
        } else if !b[i].is_nan() {
            b[i] = b[i].min(v);
            b[i + 2] = b[i + 2].max(v);
        }
    };
    match raw.into() {
        BoxInput::Rectangle(rect) => b = rect,
        BoxInput::Flat(raw) if raw.len() == 4 => b.copy_from_slice(raw),
        BoxInput::Flat(raw) if raw.len() >= 8 => {
            for (i, &v) in raw.iter().enumerate() {
                add(i % 2, v);
            }
        }
        BoxInput::Points(raw) if !raw.is_empty() => {
            for &[x, y] in raw {
                add(0, x);
                add(1, y);
            }
        }
        _ => return Ok(None),
    }
    let mut pixels = pixel_bounds(b)?;
    if let Some(size) = image_size {
        let [h, w] = size.map(|v| i64::try_from(v).unwrap_or(i64::MAX));
        for (v, limit) in pixels.iter_mut().zip([w, h, w, h]) {
            *v = (*v).clamp(0, limit);
        }
    }
    Ok((pixels[0] < pixels[2] && pixels[1] < pixels[3]).then_some(pixels))
}

/// 顺序为第二框在第一框左、右、上、下的四个严格分离标记，贴边不算分离。
pub fn bbox_relative_pos(a: BBox, b: BBox) -> (bool, bool, bool, bool) {
    (b[2] < a[0], a[2] < b[0], b[3] < a[1], a[3] < b[1])
}
/// 用二进制缩放和乘加余数校正平方和开方，避免系统 hypot 的末位偏差。
pub fn hypot(x: f64, y: f64) -> f64 {
    if !x.is_finite() || !y.is_finite() {
        return x.hypot(y);
    }
    let (x, y) = (x.abs().max(y.abs()), x.abs().min(y.abs()));
    if y == 0. {
        return x;
    }
    let exponent = x.to_bits() >> 52;
    let scale = f64::from_bits((2046 - exponent).max(1) << 52);
    let (a, b) = (x * scale, y * scale);
    let (p, q) = (a * a, b * b);
    let sum = p + q;
    let error = (p - sum) + q + a.mul_add(a, -p) + b.mul_add(b, -q);
    let h = sum.sqrt();
    let residual = (-h).mul_add(h, sum) + error;
    (h + residual / (2. * h)) / scale
}
/// 计算不相交矩形最近边或角之间的距离，倒置输入也按原版的角点优先级处理。
pub fn bbox_distance(a: BBox, b: BBox) -> f64 {
    let (l, r, d, u) = bbox_relative_pos(a, b);
    if u && l {
        hypot(a[0] - b[2], a[3] - b[1])
    } else if l && d {
        hypot(a[0] - b[2], a[1] - b[3])
    } else if d && r {
        hypot(a[2] - b[0], a[1] - b[3])
    } else if r && u {
        hypot(a[2] - b[0], a[3] - b[1])
    } else if l {
        a[0] - b[2]
    } else if r {
        b[0] - a[2]
    } else if d {
        a[1] - b[3]
    } else if u {
        b[1] - a[3]
    } else {
        0.
    }
}
/// 两个矩形中心的欧氏距离。
pub fn bbox_center_distance(a: BBox, b: BBox) -> f64 {
    let (a, b) = (bbox_center(a), bbox_center(b));
    hypot(a[0] - b[0], a[1] - b[1])
}
/// 交集相对较小矩形的覆盖比例。
pub fn calculate_overlap_area_2_minbox_area_ratio(a: BBox, b: BBox) -> f64 {
    core::overlap(a, b, true)
}
/// 交集相对第一矩形的覆盖比例。
pub fn calculate_overlap_area_in_bbox1_area_ratio(a: BBox, b: BBox) -> f64 {
    core::overlap(a, b, false)
}
