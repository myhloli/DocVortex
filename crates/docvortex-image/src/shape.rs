//! 八连通组件、有序轮廓、包围矩形、折线简化及矩形核形态学。
use super::*;
use std::{any::TypeId, cmp::Ordering};

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Morphology {
    #[default]
    Dilate,
    Erode,
    Close,
}

/// 排序后对每个样本赋秩，相等样本仍由内核选择原始位置，保持有符号零和 NaN 载荷。
fn ranks<T: Copy + PartialOrd>(a: &[T]) -> (Vec<u64>, Option<u64>) {
    let mut order = (0..a.len()).collect::<Vec<_>>();
    order.sort_unstable_by(|&i, &j| {
        let (x, y) = (a[i], a[j]);
        x.partial_cmp(&y).unwrap_or_else(|| {
            x.partial_cmp(&x)
                .is_none()
                .cmp(&y.partial_cmp(&y).is_none())
        })
    });
    let mut ranks = vec![0; a.len()];
    let mut rank = 0;
    for (i, &j) in order.iter().enumerate() {
        if a[j].partial_cmp(&a[j]).is_none() {
            return (ranks, Some(0));
        }
        if i == 0 || a[j].partial_cmp(&a[order[i - 1]]) != Some(Ordering::Equal) {
            rank += 1
        }
        ranks[j] = rank;
    }
    (ranks, None)
}
/// 在任意实数位深上进行膨胀、腐蚀或先膨胀后腐蚀的闭运算。
pub fn morphology<T: Pod + PartialOrd>(
    image: &ImageArray<T>,
    kernel: [usize; 2],
    op: Morphology,
) -> Result<ImageArray<T>> {
    let [w, h] = image.size();
    let [kw, kh] = kernel;
    if image.channels != 1 || kw == 0 || kh == 0 {
        return Err(invalid("Expected 2D image and positive rectangular kernel"));
    }
    if op == Morphology::Close {
        return morphology(
            &morphology(image, kernel, Morphology::Dilate)?,
            kernel,
            Morphology::Erode,
        );
    }
    let dilate = op == Morphology::Dilate;
    if TypeId::of::<T>() == TypeId::of::<u8>() {
        let raw = native::morphology(
            bytemuck::cast_slice(image.pixels()),
            w,
            h,
            kw.min(w.saturating_mul(2)),
            kh.min(h.saturating_mul(2)),
            dilate,
        )
        .map_err(invalid)?;
        return image.output([w, h], raw);
    }
    let (r, nan) = ranks(image.pixels());
    let indices = native::morphology_indices(&r, w, h, kw, kh, dilate, nan).map_err(invalid)?;
    ImageArray::new(
        w,
        h,
        1,
        indices.iter().map(|&i| image.pixels[i as usize]).collect(),
    )
}
/// 二维掩码按非零判断前景，浮点 NaN 按原版作为前景。
fn binary<T: Default + PartialEq>(image: &ImageArray<T>) -> Result<Vec<u8>> {
    if image.channels != 1 {
        return Err(invalid("Expected 2D mask"));
    }
    let zero = T::default();
    Ok(image.pixels.iter().map(|x| u8::from(*x != zero)).collect())
}
pub type ComponentLabels = (usize, ImageArray<i32>, Vec<[i32; 5]>);
/// 返回包含背景的标签总数、标签平面及每类的左上角、宽高和面积。
pub fn label_components<T: Default + PartialEq>(mask: &ImageArray<T>) -> Result<ComponentLabels> {
    let (bytes, stats) =
        native::components(&binary(mask)?, mask.width, mask.height).map_err(invalid)?;
    let labels = ImageArray::new(
        mask.width,
        mask.height,
        1,
        bytemuck::pod_collect_to_vec(&bytes),
    )?;
    Ok((stats.len(), labels, stats))
}
/// 按原图扫描顺序追踪连通区域的边界，可选择只返回外轮廓。
pub fn trace_contours<T: Default + PartialEq>(
    mask: &ImageArray<T>,
    external_only: bool,
) -> Result<Vec<Vec<[i32; 2]>>> {
    native::contours(&binary(mask)?, mask.width, mask.height, external_only).map_err(invalid)
}
pub type Rectangle = ([f32; 2], [f32; 2], f32);
/// 在单精度凸包上求最小面积包围矩形，保留点、线段及空输入的方向约定。
pub fn minimum_rectangle<T: Coordinate>(points: &[[T; 2]]) -> Result<Rectangle> {
    let values: Vec<_> = points.iter().map(|p| p.map(|x| x.value() as f32)).collect();
    if !values.iter().flatten().all(|x| x.is_finite()) {
        return Err(invalid("Non-finite rectangle points"));
    }
    let [x, y, w, h, a] = native::minimum_rectangle(&native::convex_hull(&values));
    Ok(([x, y], [w, h], a))
}
/// 按固定绕序从中心、宽高及角度还原四个角。
pub fn rectangle_corners(([x, y], [w, h], angle): Rectangle) -> [[f32; 2]; 4] {
    let r = angle as f64 * std::f64::consts::PI / 180.;
    let (a, b) = ((r.sin() * 0.5) as f32, (r.cos() * 0.5) as f32);
    [
        [x - a * h - b * w, y + b * h - a * w],
        [x + a * h - b * w, y - b * h - a * w],
        [x + a * h + b * w, y - b * h + a * w],
        [x - a * h + b * w, y + b * h + a * w],
    ]
}
/// 先转换再做减法，防止整型坐标相减溢出。
fn delta<T: Coordinate>(p: [T; 2], s: [T; 2]) -> [f64; 2] {
    [p[0].value() - s[0].value(), p[1].value() - s[1].value()]
}
/// 计算投影所需的二维点积。
fn dot([x, y]: [f64; 2], [a, b]: [f64; 2]) -> f64 {
    x * a + y * b
}
/// 计算有向面积的两倍。
fn cross([x, y]: [f64; 2], [a, b]: [f64; 2]) -> f64 {
    x * b - y * a
}

/// 从远点对开始按点到有限线段的距离拆分，再清理满足阈值的斜边内部点。
pub fn simplify_contour<T: Coordinate>(
    points: &[[T; 2]],
    epsilon: f64,
    closed: bool,
) -> Result<Vec<[T; 2]>> {
    if !epsilon.is_finite() || epsilon < 0. {
        return Err(invalid("Contour epsilon must be finite and non-negative"));
    }
    let n = points.len();
    if n == 0 {
        return Ok(Vec::new());
    }
    let (mut stack, mut out) = (Vec::new(), Vec::new());
    let eps = epsilon * epsilon;
    let cycle = closed || points[0] == points[n - 1];
    if cycle {
        let (mut pos, mut distant, mut maximum) = (0, 0, 0.);
        for _ in 0..if closed { 3 } else { 1 } {
            pos = (pos + distant) % n;
            maximum = 0.;
            for i in 1..n {
                let d = delta(points[(pos + i) % n], points[pos]);
                let distance = dot(d, d);
                if distance > maximum {
                    maximum = distance;
                    distant = i
                }
            }
        }
        if maximum <= eps {
            out.push(points[pos])
        } else {
            let right = (pos + distant) % n;
            stack.extend([(right, pos), (pos, right)])
        }
    } else {
        stack.push((0, n - 1))
    }
    while let Some((l, r)) = stack.pop() {
        let (p, q) = (points[l], points[r]);
        let d = delta(q, p);
        let len = dot(d, d);
        let (mut far, mut maximum, mut i) = (l, 0., (l + 1) % n);
        while i != r {
            let s = delta(points[i], p);
            let projection = dot(s, d);
            let distance = if projection < 0. {
                dot(s, s) * len
            } else if projection > len {
                let e = delta(points[i], q);
                dot(e, e) * len
            } else {
                cross(s, d).powi(2)
            };
            if distance > maximum {
                maximum = distance;
                far = i
            }
            i = (i + 1) % n;
        }
        if maximum <= eps * len || far == l {
            out.push(p)
        } else {
            stack.extend([(far, r), (l, far)])
        }
    }
    if !cycle {
        out.push(points[n - 1])
    }
    let count = out.len();
    if count <= 2 {
        return Ok(out);
    }
    let mut keep = count;
    let mut start = out[if closed { count - 1 } else { 0 }];
    let mut write = usize::from(!closed);
    let mut point = out[write];
    let mut pos = write + 1;
    let mut i = write;
    while i < count - usize::from(!closed) && keep > 2 {
        let end = out[pos];
        pos = (pos + 1) % count;
        let d = delta(end, start);
        let offset = delta(point, start);
        let remove = cross(offset, d).powi(2) <= 0.5 * eps * dot(d, d)
            && d[0] != 0.
            && d[1] != 0.
            && dot(offset, delta(end, point)) >= 0.;
        if remove {
            keep -= 1;
            start = end;
            point = out[pos];
            pos = (pos + 1) % count;
            i += 2;
        } else {
            start = point;
            point = end;
            i += 1;
        }
        out[write] = start;
        write = (write + 1) % count;
    }
    if !closed {
        out[write] = point
    }
    out.truncate(keep);
    Ok(out)
}
/// 依照数组规约的八路分块顺序累计浮点量，减少求和误差。
pub(crate) fn sum(values: &[f64]) -> f64 {
    if values.len() < 8 {
        return values.iter().sum();
    }
    if values.len() > 128 {
        let mid = (values.len() / 2) & !7;
        return sum(&values[..mid]) + sum(&values[mid..]);
    }
    let mut acc = [0.; 8];
    let (parts, remainder) = values.as_chunks::<8>();
    for row in parts {
        for (a, x) in acc.iter_mut().zip(row) {
            *a += x
        }
    }
    let total = ((acc[0] + acc[1]) + (acc[2] + acc[3])) + ((acc[4] + acc[5]) + (acc[6] + acc[7]));
    remainder.iter().fold(total, |a, b| a + b)
}
/// 由相邻点叉积的闭合和得到无符号面积。
pub fn contour_area<T: Coordinate>(points: &[[T; 2]]) -> f64 {
    let n = points.len();
    if n < 3 {
        return 0.;
    }
    let terms: Vec<_> = points
        .iter()
        .enumerate()
        .map(|(i, p)| cross(points[(i + n - 1) % n].map(T::value), p.map(T::value)))
        .collect();
    sum(&terms).abs() * 0.5
}
/// 线段长度按单精度开方、双精度求和，可选择包含最后一条闭合边。
pub fn contour_length<T: Coordinate>(points: &[[T; 2]], closed: bool) -> f64 {
    let n = points.len();
    if n < 2 {
        return 0.;
    }
    let lengths: Vec<_> = (usize::from(!closed)..n)
        .map(|i| {
            let d =
                |k: usize| points[i][k].value() as f32 - points[(i + n - 1) % n][k].value() as f32;
            (d(0) * d(0) + d(1) * d(1)).sqrt() as f64
        })
        .collect();
    sum(&lengths)
}
