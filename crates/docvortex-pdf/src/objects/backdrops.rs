//! 以原始像素的亮度、梯度以及各覆盖层以外的透明度识别浅色背景。
use super::{
    bitmap::{Pixels, within},
    *,
};
/// 同一块连续区域的全部颜色通道都应足够浅，横纵两个方向在各个采样步长上都必须平缓。
fn pale(p: &Pixels, [l, t, r, b]: [usize; 4], min: u8, limits: &[(usize, u8)]) -> bool {
    if l >= r || t >= b || r > p.w || b > p.h {
        return false;
    }
    for y in t..b {
        for x in l..r {
            let start = (y * p.w + x) * 3;
            for i in start..start + 3 {
                let v = p.data[i];
                if v < min {
                    return false;
                }
                for &(step, limit) in limits {
                    if x + step < r && v.abs_diff(p.data[i + step * 3]) > limit
                        || y + step < b && v.abs_diff(p.data[i + step * p.w * 3]) > limit
                    {
                        return false;
                    }
                }
            }
        }
    }
    true
}
/// 只检查外图中未被内图覆盖的四块边缘，按仿射矩阵方向还原源像素位置。
pub(super) fn diffuse(n: &PageNode<'_, '_>, g: PageGeometry, outer: Box4, inner: Box4) -> bool {
    if !within(n, 3_000_000) {
        return false;
    }
    let Some(b) = n.bitmap(false, 3_000_000) else {
        return false;
    };
    let p = Pixels::rgb(&b, false);
    let [a, _, _, d, e, f] = n.matrix;
    let (left, top) = (e.min(e + a) - g.bbox.0, g.bbox.3 - f.max(f + d));
    let [x, y, r, b] = outer;
    let [u, v, s, t] = inner;
    for [x0, y0, x1, y1] in [[x, y, r, v], [x, v, u, t], [s, v, r, t], [x, t, r, b]] {
        if x0 >= x1 || y0 >= y1 {
            continue;
        }
        let range = |start: f64, end: f64, origin: f64, length: f64, n: usize| {
            let l = (((start - origin) * n as f64 / length.abs()).floor() as usize).min(n);
            let r = (((end - origin) * n as f64 / length.abs()).ceil() as usize).min(n);
            if length < 0. { (n - r, n - l) } else { (l, r) }
        };
        let (l, r) = range(x0, x1, left, a, p.w);
        let (t, b) = range(y0, y1, top, d, p.h);
        if !pale(&p, [l, t, r, b], 150, &[(1, 10), (3, 15)]) {
            return false;
        }
    }
    true
}
/// 原图边长必须支持相邻点和跨一个局部尺度两种差分。
fn gradient(n: &PageNode<'_, '_>) -> bool {
    if !within(n, 500_000) {
        return false;
    }
    let Some(b) = n.bitmap(false, 500_000) else {
        return false;
    };
    if b.width.min(b.height) <= 1 {
        return false;
    }
    let p = Pixels::rgb(&b, false);
    pale(
        &p,
        [0, 0, p.w, p.h],
        192,
        &[(1, 12), ((p.w.min(p.h) / 32).max(1), 14)],
    )
}
/// 排除后绘图层和一圈边缘后，开阔区域应完全不透明且不少于全部采样的四成。
fn opaque(alpha: Pixels, b: Box4, later: &[PdfImageInfo]) -> bool {
    let (dx, dy) = (
        (b[2] - b[0]) / alpha.w as f64,
        (b[3] - b[1]) / alpha.h as f64,
    );
    let mut count = 0;
    for row in 1..alpha.h - 1 {
        let y = b[1] + dy * (row as f64 + 0.5);
        for col in 1..alpha.w - 1 {
            let x = b[0] + dx * (col as f64 + 0.5);
            if later.iter().any(|v| {
                let [l, t, r, d] = v.bbox;
                d > b[1] && t < b[3] && l - dx <= x && x <= r + dx && t - dy <= y && y <= d + dy
            }) {
                continue;
            }
            if alpha.data[row * alpha.w + col] != 255 {
                return false;
            }
            count += 1;
        }
    }
    count as f64 >= 0.4 * alpha.data.len() as f64
}
/// 至少三组已证实面板位于同一横向色带时才测试它的底图属性。
pub(super) fn attach(nodes: &[&PageNode<'_, '_>], infos: &mut [PdfImageInfo], g: PageGeometry) {
    if g.rotation != 0
        || infos
            .iter()
            .filter(|v| !v.composite_inner_bboxes.is_empty())
            .count()
            < 3
    {
        return;
    }
    let [w, h] = document::visual_size(g);
    for (i, n) in nodes.iter().enumerate() {
        let b = infos[i].bbox;
        let [a, x, y, d, _, _] = n.matrix;
        if n.depth != 0
            || x.abs() + y.abs() > 1e-6
            || a.abs().min(d.abs()) <= 0.
            || a.abs().max(d.abs()) > 1600.
            || b[0] > 0.02 * w
            || b[2] < 0.98 * w
            || !(0.15 * h..=0.5 * h).contains(&(b[3] - b[1]))
        {
            continue;
        }
        let later = &infos[i + 1..];
        if later
            .iter()
            .filter(|v| {
                !v.composite_inner_bboxes.is_empty() && b[1] <= v.bbox[1] && v.bbox[3] <= b[3]
            })
            .count()
            < 3
            || !gradient(n)
        {
            continue;
        }
        if composites::isolated(n, b, g).is_some_and(|alpha| opaque(alpha, b, later)) {
            infos[i].quiet_band_backdrop = true
        }
    }
}
