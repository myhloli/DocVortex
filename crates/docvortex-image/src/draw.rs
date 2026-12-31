//! 普通整数描线采用与 Pillow 13.0.0 相同的几何和边界舍入规则，许可见 licenses/pillow.txt。
//! 抗锯齿与多边形掩码沿用 Rust 的独立扫描内核。
use super::*;
use docvortex_core::image_drawing;

/// 扫描填充一个或多个整数多边形，输出形状参数采用高、宽顺序。
pub fn rasterize_polygons(
    [h, w]: [usize; 2],
    polygons: &[Vec<[i32; 2]>],
    value: u8,
) -> Result<ImageArray> {
    if h == 0 || w == 0 || h.checked_mul(w).is_none_or(|n| n > isize::MAX as usize) {
        return Err(invalid("Invalid polygon image shape or value"));
    }
    ImageArray::new(
        w,
        h,
        1,
        image_drawing::polygons(w, h, polygons, value).map_err(invalid)?,
    )
}
/// 在返回的独立图像上绘制一条线，首尾像素都包括在内。
pub fn draw_line(
    image: &ImageArray,
    [x, y]: [i32; 2],
    [u, v]: [i32; 2],
    value: u8,
    width: usize,
    antialias: bool,
) -> Result<ImageArray> {
    if width == 0 {
        return Err(invalid("Lines require uint8 image and positive width"));
    }
    draw_lines(image, &[[x, y, u, v]], value, width, antialias)
}
/// 批量绘制离散线段，避免每条都复制图像，空输入也返回独立像素。
pub fn draw_lines(
    image: &ImageArray,
    lines: &[[i32; 4]],
    value: u8,
    width: usize,
    antialias: bool,
) -> Result<ImageArray> {
    image.check()?;
    if width == 0 || width > i32::MAX as usize {
        return Err(invalid("Lines require uint8 input and positive width"));
    }
    if antialias {
        let data = image_drawing::lines(
            &image.pixels,
            image.width,
            image.height,
            image.channels,
            lines,
            value,
            width,
        )
        .map_err(invalid)?;
        return image.output(image.size(), data);
    }
    let mut out = image.clone();
    for line in lines {
        let [x, y, u, v] = line.map(i64::from);
        if width == 1 || x == u && y == v {
            thin(&mut out, [x, y], [u, v], value)
        } else {
            wide(&mut out, [x, y], [u, v], value, width)
        }
    }
    Ok(out)
}
/// 数字画笔只填入首通道，其余通道按打包整数的高字节处理。
fn span(img: &mut ImageArray, y: i64, l: i64, r: i64, value: u8) {
    if !(0..img.height as i64).contains(&y) {
        return;
    }
    let (l, r) = (l.max(0), r.min(img.width as i64 - 1));
    if l > r {
        return;
    }
    let start = (y as usize * img.width + l as usize) * img.channels;
    let len = (r - l + 1) as usize * img.channels;
    for p in img.pixels[start..start + len].chunks_exact_mut(img.channels) {
        p[0] = value;
        p[1..].fill(0)
    }
}
/// 在主轴可见区间以整数商直接计算次轴落点，避免对画外的巨大线段逐点推进。
fn thin(img: &mut ImageArray, a: [i64; 2], b: [i64; 2], value: u8) {
    let delta = [b[0] - a[0], b[1] - a[1]];
    let i = usize::from(delta[1].abs() > delta[0].abs());
    let n = delta[i].abs();
    if n == 0 {
        return span(img, a[1], a[0], a[0], value);
    }
    let s = delta[i].signum();
    let edge = img.size()[i] as i64 - 1;
    let (lo, hi) = if s > 0 {
        (-a[i], edge - a[i])
    } else {
        (a[i] - edge, a[i])
    };
    for k in lo.max(0)..=hi.min(n) {
        let mut p = a;
        p[i] += s * k;
        let d = delta[1 - i];
        p[1 - i] +=
            d.signum() * ((k as i128 * d.abs() as i128 + (n / 2) as i128) / n as i128) as i64;
        span(img, p[1], p[0], p[0], value)
    }
}
#[derive(Clone, Copy)]
struct Edge {
    x: i64,
    y: i64,
    lo: i64,
    hi: i64,
    slope: f32,
}
impl Edge {
    /// 从未倒序的起点计算交点，保留斜率的单精度舍入。
    fn at(self, y: i64) -> f32 {
        ((y - self.y) as f32).mul_add(self.slope, self.x as f32)
    }
    /// 标记扫描线是否穿过端点。
    fn end(self, y: i64) -> bool {
        y == self.lo || y == self.hi
    }
}
/// 在恰为半像素时向零舍入。
fn inward(x: f64) -> i64 {
    ((x.abs() - 0.5).ceil().copysign(x)) as i64
}
/// 宽线展开为平端四边形，两侧厚度分别按半径向上及向下取整。
fn wide(img: &mut ImageArray, [x, y]: [i64; 2], [u, v]: [i64; 2], value: u8, width: usize) {
    let (dx, dy) = ((u - x) as f64, (v - y) as f64);
    let length = dx.hypot(dy);
    let (a, b) = (
        ((width - 1) / 2) as f64 / length,
        (width / 2) as f64 / length,
    );
    let (p, q, s, t) = (
        inward(a * dy),
        inward(b * dy),
        inward(a * dx),
        inward(b * dx),
    );
    let corners = [
        [x - p, y + t],
        [u - p, v + t],
        [u + q, v - s],
        [x + q, y - s],
    ];
    let mut edges = Vec::with_capacity(4);
    for i in 0..4 {
        let [x, y] = corners[i];
        let [u, v] = corners[(i + 1) % 4];
        if y == v {
            span(img, y, x.min(u), x.max(u), value)
        } else {
            edges.push(Edge {
                x,
                y,
                lo: y.min(v),
                hi: y.max(v),
                slope: (u - x) as f32 / (v - y) as f32,
            })
        }
    }
    let low = corners.map(|p| p[1]).into_iter().min().unwrap().max(0);
    let high = corners
        .map(|p| p[1])
        .into_iter()
        .max()
        .unwrap()
        .min(img.height as i64);
    let mut xs = Vec::with_capacity(8);
    for y in low..=high {
        xs.clear();
        for (i, &e) in edges.iter().enumerate() {
            if !(e.lo..=e.hi).contains(&y) {
                continue;
            }
            let mut x = e.at(y);
            if y == e.hi && y < high {
                xs.push(x)
            } else if e.end(y) && e.slope != 0. {
                let row = if y == e.hi { y - 1 } else { y + 1 };
                if let Some(other) = edges[..i].iter().find(|o| {
                    o.end(y)
                        && o.slope != 0.
                        && x.round() == o.at(y).round()
                        && (o.lo..=o.hi).contains(&row)
                }) {
                    let (a, b) = (e.at(row), other.at(row));
                    if x > a + 1. && x > b + 1. {
                        x = a.max(b).round() + 1.
                    } else if x < a - 1. && x < b - 1. {
                        x = a.min(b).round() - 1.
                    }
                }
            }
            xs.push(x);
        }
        xs.sort_by(f32::total_cmp);
        for pair in xs.as_chunks::<2>().0 {
            span(
                img,
                y,
                pair[0].round() as i64,
                inward(pair[1] as f64),
                value,
            )
        }
    }
}
