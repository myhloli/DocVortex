//! 先按目标坐标生成采样索引及权重，实际像素运算复用独立数值内核。
use super::*;
#[derive(Clone, Copy, Default, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Interpolation {
    Nearest,
    #[default]
    Linear,
    Cubic,
    Area,
    Lanczos4,
}
use Interpolation::*;
type Axis = (Vec<Vec<usize>>, Vec<Vec<f32>>);

/// 保持先计算归一化正弦再计算四瓣窗口的双精度顺序。
fn sinc(x: f64) -> f64 {
    let t = x * std::f64::consts::PI;
    if t == 0. { 1. } else { t.sin() / t }
}
/// 从源坐标的小数部分生成双线性、双三次或四瓣 Lanczos 权重。
fn weights(x: f32, mode: Interpolation) -> Vec<f32> {
    match mode {
        Linear | Area => vec![1. - x, x],
        Cubic => {
            let a = -0.75_f32;
            let p = x + 1.;
            let w0 = a.mul_add(p, -5. * a).mul_add(p, 8. * a).mul_add(p, -4. * a);
            let central = |v: f32| ((a + 2.).mul_add(v, -(a + 3.)) * v).mul_add(v, 1.);
            let w1 = central(x);
            let w2 = central(1. - x);
            vec![w0, w1, w2, 1. - w0 - w1 - w2]
        }
        Lanczos4 => {
            let mut w = std::array::from_fn::<_, 8, _>(|i| {
                let t = f64::from(x) + 3. - i as f64;
                (sinc(t) * sinc(t / 4.)) as f32
            });
            let sum = ((w[0] + w[1]) + (w[2] + w[3])) + ((w[4] + w[5]) + (w[6] + w[7]));
            for a in &mut w {
                *a /= sum
            }
            w.to_vec()
        }
        Nearest => vec![1.],
    }
}
/// 越界采样投影到两端，每个通道沿用同一像素索引。
fn clamp_index(pos: i64, n: usize) -> usize {
    pos.clamp(0, n as i64 - 1) as usize
}
/// 标准中心对齐坐标。显式 scale 保持输入比例，不由取整后的尺寸倒推。
fn axis(
    src: usize,
    dst: usize,
    mode: Interpolation,
    horizontal: bool,
    factor: Option<f64>,
    fixed: bool,
) -> Axis {
    let scale = 1. / factor.unwrap_or(dst as f64 / src as f64);
    (0..dst)
        .map(|i| {
            if mode == Nearest {
                return (vec![(i as f64 * scale) as usize], vec![1.]);
            }
            let (mut base, mut frac) = if mode == Area {
                let base = (i as f64 * scale).floor();
                let f = ((i + 1) as f64 - (base + 1.) / scale) as f32;
                (base as i64, f.max(0.).fract())
            } else {
                let x = ((i as f64 + 0.5) * scale - 0.5) as f32;
                (x.floor() as i64, x - x.floor())
            };
            if horizontal && matches!(mode, Linear | Area) && (base < 0 || base >= src as i64 - 1) {
                base = clamp_index(base, src) as i64;
                frac = 0.;
            }
            let mut w = weights(frac, mode);
            let begin = base + 1 - (w.len() / 2) as i64;
            let indices = (0..w.len())
                .map(|k| clamp_index(begin + k as i64, src))
                .collect();
            if fixed {
                for b in &mut w {
                    *b = (*b * 2048.).round_ties_even()
                }
            }
            (indices, w)
        })
        .unzip()
}
/// 面积缩小时严格按源像素覆盖目标窗口的长度分配权重。
fn area(src: usize, dst: usize) -> Axis {
    let ratio = src as f64 / dst as f64;
    (0..dst)
        .map(|i| {
            let left = i as f64 * ratio;
            let right = ((i + 1) as f64 * ratio).min(src as f64);
            (left.floor() as usize..right.ceil() as usize)
                .filter_map(|j| {
                    let span = right.min((j + 1) as f64) - left.max(j as f64);
                    (span > 0.).then_some((j, (span / (right - left)) as f32))
                })
                .unzip::<_, _, Vec<_>, Vec<_>>()
        })
        .unzip()
}
/// 八位线性插值按通道、缩放倍率和完整向量块选择旧版定点路径。
fn method([w, h]: [usize; 2], c: usize, [x, y]: [usize; 2], scale: Option<[f64; 2]>) -> u8 {
    if c == 1
        && [2, 4]
            .into_iter()
            .any(|v| x == w * v && y == h * v && scale.is_none_or(|s| s == [v as f64; 2]))
    {
        return 8;
    }
    let mono = c == 1 && w >= 8 && x >= 8 && y >= 8;
    if let Some([a, b]) = scale {
        return if mono && a >= 1. && b >= 1. { 5 } else { 1 };
    }
    if c <= 3
        && x < w
        && y < h
        && x * 3 >= w
        && x * c >= 8
        && w * c >= if c != 3 && x * 2 >= w { 16 } else { 32 }
    {
        return 4;
    }
    if (mono && (x >= w && y >= h || w > x * 2 || h > y * 2))
        || (c == 4 && w >= 2 && x >= 2 && y >= 8 && (w != x * 2 || h != y * 2))
    {
        return 5;
    }
    1
}
/// 还原八位下采样的水平块步进。三通道每三个块回到相同相位，尾块重新对齐。
fn block_axis(src: usize, dst: usize, c: usize) -> Axis {
    let count = dst * c;
    let ratio = if dst * 2 >= src { 2 } else { 3 };
    let full = if src * c >= 16 * ratio {
        count / 32 * 2
    } else {
        0
    };
    let mut coords = vec![0_i64; count];
    let rounded = |n: usize| ((n as i128 * src as i128 + dst as i128 / 2) / dst as i128) as i64;
    let aligned = |i: usize| rounded((i << 16) + 32768) - 32768 + 128;
    let mut store = |pos: usize, width: usize, base: i64, incremental: bool| {
        for (j, v) in coords[pos..pos + width].iter_mut().enumerate() {
            let shift = (j + pos % c) / c;
            *v = base
                + if incremental {
                    shift as i64 * rounded(65536)
                } else {
                    rounded(shift << 16)
                };
        }
    };
    if c == 3 {
        let mut groups = full;
        while groups > 0 {
            let pos = (groups - 1) * 16;
            if (aligned(pos / 3) >> 16) as usize * 3 + pos % 3 + 16 * ratio <= src * 3 {
                break;
            }
            groups -= 1;
        }
        let mut base = aligned(0);
        let mut handled = 0;
        let mut reset = 0;
        for _ in 0..if full > 3 { groups / 3 } else { 0 } {
            if reset == 170 {
                base = aligned(handled * 16 / 3);
                reset = 0
            } else {
                reset += 1
            }
            for n in [5, 5, 6] {
                store(handled * 16, 16, base, false);
                base += rounded(n << 16);
                handled += 1;
            }
        }
        for i in handled..full {
            store(i * 16, 16, aligned(i * 16 / 3), true)
        }
    } else {
        let mut base = aligned(0);
        for i in 0..full {
            if i % 512 == 0 {
                base = aligned(i * 16 / c)
            }
            store(i * 16, 16, base, false);
            base += rounded((16 / c) << 16);
        }
    }
    let mut pos = full * 16;
    while pos < count {
        pos = pos.min(count - 8);
        store(pos, 8, aligned(pos / c), c == 3);
        pos += 8;
    }
    coords.into_iter().map(|q| fixed_pair(q, src)).unzip()
}
/// 取定点坐标中的高八位小数，分别截断左、右邻点。
fn fixed_pair(q: i64, src: usize) -> (Vec<usize>, Vec<f32>) {
    let f = ((q & 65535) >> 8) as f32;
    (
        vec![clamp_index(q >> 16, src), clamp_index((q >> 16) + 1, src)],
        vec![256. - f, f],
    )
}
/// 另一条向量路径按单精度坐标计算七位权重，在核内分两次舍入。
fn linear_axis(src: usize, dst: usize, m: u8, factor: Option<f64>) -> Axis {
    let ratio = factor.map(|s| 1. / s).unwrap_or(src as f64 / dst as f64) as f32;
    let offset = ratio * 0.5 - 0.5;
    (0..dst)
        .map(|i| {
            if m == 4 {
                let q =
                    ((((i as i128) << 16) + 32768) * src as i128 + dst as i128 / 2) / dst as i128;
                fixed_pair(q as i64 - 32768 + 128, src)
            } else {
                let x = (i as f32).mul_add(ratio, offset);
                let base = x.floor();
                let left = ((base + 1. - x) * 128.).trunc();
                (
                    vec![
                        clamp_index(base as i64, src),
                        clamp_index(base as i64 + 1, src),
                    ],
                    vec![left, 128. - left],
                )
            }
        })
        .unzip()
}
/// 缩放图像。参数 size 与 scale 必须且只能提供其一，输出始终持有新数组。
pub fn resize_image<T: Sample>(
    image: &ImageArray<T>,
    size: Option<[usize; 2]>,
    mode: Interpolation,
    scale: Option<[f64; 2]>,
) -> Result<ImageArray<T>> {
    image.check()?;
    let [w, h] = image.size();
    let c = image.channels;
    let [tw, th] = match (size, scale) {
        (Some(_), Some(_)) => return Err(invalid("Provide size or scale, not both")),
        (Some(s), None) => s,
        (None, Some([x, y])) if x > 0. && x.is_finite() && y > 0. && y.is_finite() => [
            (w as f64 * x).round_ties_even() as usize,
            (h as f64 * y).round_ties_even() as usize,
        ],
        _ => return Err(invalid("Positive scale is required when size is omitted")),
    };
    if tw == 0 || th == 0 {
        return Err(invalid("Invalid image size or interpolation"));
    }
    if w == tw && h == th {
        return Ok(image.clone());
    }
    let depth = size_of::<T>() as u8;
    if tw
        .checked_mul(th)
        .and_then(|n| n.checked_mul(c * depth as usize))
        .is_none_or(|n| n > isize::MAX as usize)
        || tw.max(th) > isize::MAX as usize / size_of::<Vec<usize>>()
    {
        return Err(invalid("output size overflow"));
    }
    let m = if mode == Linear && depth == 1 {
        method([w, h], c, [tw, th], scale)
    } else {
        1
    };
    let half = w == tw * 2 && h == th * 2;
    let (fx, fy) = (scale.map(|s| s[0]), scale.map(|s| s[1]));
    let (method, (xi, xw), (yi, yw)) = if matches!(m, 4 | 5) {
        (
            m,
            if m == 4 {
                block_axis(w, tw, c)
            } else {
                linear_axis(w, tw, m, fx)
            },
            linear_axis(h, th, m, fy),
        )
    } else if (mode == Area || mode == Linear && half) && w >= tw && h >= th {
        (
            if depth == 1 && half && c != 2 { 7 } else { 3 },
            area(w, tw),
            area(h, th),
        )
    } else {
        let fixed = depth == 1 && mode != Nearest;
        let algorithm = match mode {
            _ if !fixed => 0,
            Linear if m == 8 => 2,
            Linear | Area => 1,
            Cubic => 6,
            _ => 2,
        };
        (
            algorithm,
            axis(w, tw, mode, true, fx, fixed),
            axis(h, th, mode, false, fy, fixed),
        )
    };
    let raw = native::resize(
        bytemuck::cast_slice(image.pixels()),
        w,
        h,
        c,
        depth,
        tw,
        th,
        method,
        &xi,
        &xw,
        &yi,
        &yw,
    )
    .map_err(invalid)?;
    image.output([tw, th], raw)
}
