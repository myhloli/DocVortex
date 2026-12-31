//! 矩阵求解保留输入点的单精度，所有累计和逆映射在双精度上完成。
use super::*;
pub type Affine = [[f64; 3]; 2];
pub type Perspective = [[f64; 3]; 3];
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Border {
    #[default]
    Constant,
    Replicate,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum WarpInterpolation {
    Nearest,
    #[default]
    Linear,
    Cubic,
}

/// 将前三列组织为两个独立的坐标方程，透视模式附加齐次乘积。
fn coefficients<const N: usize>(source: [[f32; 2]; N], target: [[f32; 2]; N]) -> Result<Vec<f64>> {
    if !source
        .iter()
        .chain(&target)
        .flatten()
        .all(|v| v.is_finite())
    {
        return Err(invalid(if N == 3 {
            "Non-finite affine points"
        } else {
            "Non-finite perspective points"
        }));
    }
    let mut matrix = vec![vec![0.; 2 * N]; 2 * N];
    let mut rhs = vec![0.; 2 * N];
    for i in 0..N {
        let [x, y] = source[i];
        for j in 0..2 {
            let mut_row = &mut matrix[i + j * N];
            mut_row[j * 3..j * 3 + 3].copy_from_slice(&[x as f64, y as f64, 1.]);
            let v = target[i][j];
            rhs[i + j * N] = v as f64;
            if N == 4 {
                mut_row[6] = (-x * v) as f64;
                mut_row[7] = (-y * v) as f64
            }
        }
    }
    Ok(native::linear_solve(&matrix, &rhs).unwrap_or_else(|| vec![0.; N * 2]))
}
/// 三对点估计仿射变换，奇异时返回全零系数。
pub fn affine_matrix(source: [[f32; 2]; 3], target: [[f32; 2]; 3]) -> Result<Affine> {
    let v = coefficients(source, target)?;
    Ok(std::array::from_fn(|i| {
        std::array::from_fn(|j| v[i * 3 + j])
    }))
}
/// 四对点估计投影变换，右下齐次元素固定为一。
pub fn perspective_matrix(source: [[f32; 2]; 4], target: [[f32; 2]; 4]) -> Result<Perspective> {
    let mut v = coefficients(source, target)?;
    v.push(1.);
    Ok(std::array::from_fn(|i| {
        std::array::from_fn(|j| v[i * 3 + j])
    }))
}
/// 使用带部分选主元的三阶消元同时求三个右端向量。零主元保持旧版零逆矩阵行为。
fn inverse(mut a: Perspective) -> [f64; 9] {
    let mut b = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]];
    for i in 0..3 {
        let mut pivot = i;
        for j in i + 1..3 {
            if a[j][i].abs() > a[pivot][i].abs() {
                pivot = j
            }
        }
        a.swap(i, pivot);
        b.swap(i, pivot);
        if a[i][i] == 0. {
            return [0.; 9];
        }
        for j in i + 1..3 {
            let f = a[j][i] * (1. / a[i][i]);
            for k in i + 1..3 {
                a[j][k] = (-f).mul_add(a[i][k], a[j][k])
            }
            for k in 0..3 {
                b[j][k] = (-f).mul_add(b[i][k], b[j][k])
            }
        }
    }
    for i in (0..3).rev() {
        for v in &mut b[i] {
            *v /= a[i][i]
        }
        for j in 0..i {
            for k in 0..3 {
                b[j][k] = (-a[j][i]).mul_add(b[i][k], b[j][k])
            }
        }
    }
    std::array::from_fn(|i| b[i / 3][i % 3])
}
/// 由目标像素逆映射到源图。矩阵为两行时采用仿射内核，三行采用投影内核。
pub fn warp_image<T: Sample, const N: usize>(
    image: &ImageArray<T>,
    matrix: [[f64; 3]; N],
    size: [usize; 2],
    interpolation: WarpInterpolation,
    border: Border,
    value: f32,
) -> Result<ImageArray<T>> {
    image.check()?;
    let [w, h] = size;
    if w == 0 || h == 0 {
        return Err(invalid("Unsupported warp settings"));
    }
    if !(2..=3).contains(&N) {
        return Err(invalid("Expected affine or perspective matrix"));
    }
    let mut m = [[0., 0., 1.]; 3];
    m[..N].copy_from_slice(&matrix);
    let depth = size_of::<T>();
    if w.checked_mul(h)
        .and_then(|n| n.checked_mul(image.channels * depth))
        .is_none_or(|n| n > isize::MAX as usize)
    {
        return Err(invalid("output size overflow"));
    }
    let result = native::warp(
        bytemuck::cast_slice(image.pixels()),
        image.width,
        image.height,
        image.channels,
        depth as u8,
        w,
        h,
        interpolation as u8,
        matches!(border, Border::Replicate),
        value,
        &inverse(m),
        N == 2,
    )
    .map_err(invalid)?;
    image.output(size, result)
}
/// 构造绕任意中心旋转并等比缩放的前向仿射矩阵。
pub fn rotation_matrix([x, y]: [f32; 2], angle: f64, scale: f64) -> Affine {
    let (x, y) = (x as f64, y as f64);
    let angle = angle * std::f64::consts::PI / 180.;
    let (a, b) = (angle.cos() * scale, angle.sin() * scale);
    [[a, b, (1. - a) * x - b * y], [-b, a, b * x + (1. - a) * y]]
}

/// 坐标数组保留原位深。整数点先按偶数舍入，越界时截断到可表示区间。
pub trait Coordinate: Copy + PartialEq {
    /// 读取坐标用于距离和面积运算。
    fn value(self) -> f64;
    /// 将单精度仿射输出转换到原点类型。
    fn transformed(v: f32) -> Self;
}
macro_rules! coordinates{
    ($convert:expr; $($t:ty),*)=>{$(
        impl Coordinate for $t{
            /// 对乘积或差分先扩展运算精度。
            fn value(self)->f64{self as f64}
            /// 同类型浮点保持小数，整数采用饱和转换。
            fn transformed(v:f32)->Self{($convert)(v) as Self}
        }
    )*}
}
coordinates!(f32::round_ties_even; u8,i8,i16,u16,i32,u32,i64,u64);
coordinates!(std::convert::identity; f32,f64);
/// 将仿射变换应用于点集，按水平、竖直方向逐点执行单精度融合乘加。
pub fn transform_points<T: Coordinate>(points: &[[T; 2]], matrix: Affine) -> Vec<[T; 2]> {
    let m = matrix.map(|row| row.map(|x| x as f32));
    points
        .iter()
        .map(|p| {
            let [x, y] = p.map(|x| x.value() as f32);
            m.map(|[a, b, c]| T::transformed(x.mul_add(a, y * b) + c))
        })
        .collect()
}
