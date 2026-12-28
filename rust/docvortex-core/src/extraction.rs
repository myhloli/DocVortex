//! 仅处理 PDFium 已读出的数值；不持有、传递或调用任何原生 PDF 句柄。

use crate::geometry::{Box4, Size};
pub type RawGeometry = (Box4, Option<Box4>, Option<Box4>, Option<Size>);
pub type VisualGeometry = (Box4, Option<Box4>, Option<Box4>, Option<Size>);

/// 与 Python min 保持相同的有符号零及 NaN 首项语义。
fn minimum(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}
/// 与 Python max 保持相同的首项语义。
fn maximum(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// 按 PDF 行向量约定合成对象和父级矩阵。
pub fn multiply(a: [f64; 6], b: [f64; 6]) -> [f64; 6] {
    [
        a[0] * b[0] + a[1] * b[2],
        a[0] * b[1] + a[1] * b[3],
        a[2] * b[0] + a[3] * b[2],
        a[2] * b[1] + a[3] * b[3],
        a[4] * b[0] + a[5] * b[2] + b[4],
        a[4] * b[1] + a[5] * b[3] + b[5],
    ]
}

/// 取页面视觉页尺寸；旋转 90/270 时交换宽高。
pub fn page_size(frame: [f64; 4], rotation: i32) -> (f64, f64) {
    let size = (frame[2] - frame[0], frame[3] - frame[1]);
    if rotation == 90 || rotation == 270 {
        (size.1, size.0)
    } else {
        size
    }
}

/// 按页面旋转角转换 PDF 底左坐标为页面左上坐标。
pub fn visual_point(point: (f64, f64), frame: [f64; 4], rotation: i32) -> (f64, f64) {
    let (x, y) = point;
    match rotation {
        90 => (y - frame[1], x - frame[0]),
        180 => (frame[2] - x, y - frame[1]),
        270 => (frame[3] - y, frame[2] - x),
        _ => (x - frame[0], frame[3] - y),
    }
}

/// 变换一个仿射点，不提前合并浮点加减。
pub fn apply_matrix((x, y): (f64, f64), matrix: [f64; 6]) -> (f64, f64) {
    (
        matrix[0] * x + matrix[2] * y + matrix[4],
        matrix[1] * x + matrix[3] * y + matrix[5],
    )
}

/// 合并一个裁剪路径的有限控制点，缺失或损坏的局部路径不抹掉父级裁剪。
pub fn clip_path(
    points: impl Iterator<Item = (f64, f64)>,
    parent: [f64; 6],
    inherited: Option<Box4>,
) -> Option<Box4> {
    let mut bounds: Option<Box4> = None;
    for point in points {
        let (x, y) = apply_matrix(point, parent);
        if !x.is_finite() || !y.is_finite() {
            return inherited;
        }
        bounds = Some(match bounds {
            None => [x, y, x, y],
            Some(b) => [
                minimum(b[0], x),
                minimum(b[1], y),
                maximum(b[2], x),
                maximum(b[3], y),
            ],
        });
    }
    match (bounds, inherited) {
        (Some(b), Some(old)) => Some([
            maximum(b[0], old[0]),
            maximum(b[1], old[1]),
            minimum(b[2], old[2]),
            minimum(b[3], old[3]),
        ]),
        (None, _) => inherited,
        (Some(b), None) => Some(b),
    }
}

/// 取四角的变换外框，角点顺序决定坐标相等时保留的符号。
pub fn mapped_box(b: Box4, transform: impl Fn((f64, f64)) -> (f64, f64)) -> Box4 {
    let points = [(b[0], b[1]), (b[0], b[3]), (b[2], b[1]), (b[2], b[3])].map(transform);
    let (x, y) = points[0];
    points[1..].iter().fold([x, y, x, y], |a, &(x, y)| {
        [
            minimum(a[0], x),
            minimum(a[1], y),
            maximum(a[2], x),
            maximum(a[3], y),
        ]
    })
}

/// 页面对象、文字可见性和图像分类共用相同的四角变换。
pub fn visual_box(b: Box4, frame: Box4, rotation: i32) -> Box4 {
    mapped_box(b, |p| visual_point(p, frame, rotation))
}

/// 原生字符允许逆序页框，先归一化再应用与绘图路径相同的视觉方向。
pub fn point(p: Size, frame: Box4, angle: i32) -> Size {
    let frame = [
        minimum(frame[0], frame[2]),
        minimum(frame[1], frame[3]),
        maximum(frame[0], frame[2]),
        maximum(frame[1], frame[3]),
    ];
    let (x, y) = visual_point((p[0], p[1]), frame, angle.rem_euclid(360));
    [x, y]
}

/// 按原四角遍历次序转换扩展框，非有限或零面积返回空值。
pub fn visual(raw: Option<Box4>, frame: Box4, angle: i32) -> Option<Box4> {
    let b = raw?;
    let out = mapped_box(b, |(x, y)| {
        let [x, y] = point([x, y], frame, angle);
        (x, y)
    });
    if out.iter().all(|v| v.is_finite()) && out[2] > out[0] && out[3] > out[1] {
        Some(out)
    } else {
        None
    }
}

/// 批量物化布局框与扩展框，布局框仍使用原有整数页面高度。
pub fn materialize(
    rows: Vec<RawGeometry>,
    frame: Box4,
    rounded: Size,
    angle: i32,
) -> Vec<VisualGeometry> {
    rows.into_iter()
        .map(|(selected, loose, tight, origin)| {
            let y0 = rounded[1] - (selected[1] - frame[1]);
            let y1 = rounded[1] - (selected[3] - frame[1]);
            let mut layout = [
                minimum(selected[0], selected[2]) - frame[0],
                minimum(y0, y1),
                maximum(selected[0], selected[2]) - frame[0],
                maximum(y0, y1),
            ];
            if angle != 0 {
                layout = crate::geometry::rotate(layout, rounded, (360 - angle).rem_euclid(360));
                layout = [
                    minimum(layout[0], layout[2]),
                    minimum(layout[1], layout[3]),
                    maximum(layout[0], layout[2]),
                    maximum(layout[1], layout[3]),
                ];
            }
            let origin = origin
                .map(|p| point(p, frame, angle))
                .filter(|p| p.iter().all(|v| v.is_finite()));
            (
                layout,
                visual(loose, frame, angle),
                visual(tight, frame, angle),
                origin,
            )
        })
        .collect()
}
