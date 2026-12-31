//! 从隔离 Alpha 判定屏幕边框的实际开口。裁边只在两端均存在连续墙体时放行。
use super::{Box4, bitmap::Pixels};

/// 在已排序的样本上计算线性插值分位数。
fn quantile(data: &[f64], q: f64) -> f64 {
    let pos = q * (data.len() - 1) as f64;
    let i = pos.floor() as usize;
    let t = pos - i as f64;
    let j = pos.ceil() as usize;
    if t < 0.5 {
        data[i] + (data[j] - data[i]) * t
    } else {
        data[j] - (data[j] - data[i]) * (1. - t)
    }
}
/// 从边缘向内测量末端着色位置，并校验覆盖率与厚度变化。
fn wall(
    length: usize,
    depth: usize,
    notch: bool,
    ink: impl Fn(usize, usize) -> bool,
) -> Option<f64> {
    let mut data: Vec<_> = (0..length)
        .filter_map(|i| {
            (0..depth)
                .rev()
                .find(|&j| ink(i, j))
                .map(|v| (v + 1) as f64)
        })
        .collect();
    if data.len() as f64 / (length as f64) < 0.78 {
        return None;
    }
    data.sort_by(f64::total_cmp);
    let variation = if notch { 0.5 } else { 0.3 };
    if quantile(&data, 0.9) - quantile(&data, 0.1) > 2f64.max(variation * depth as f64) {
        return None;
    }
    Some(quantile(&data, if notch { 0.25 } else { 0.5 }))
}
/// 在透明度阈值上取得精确半开边界。
pub(super) fn ink_bounds(alpha: &Pixels) -> Option<[usize; 4]> {
    let (mut l, mut t, mut r, mut b) = (alpha.w, alpha.h, 0, 0);
    for (i, &v) in alpha.data.iter().enumerate() {
        if v < 32 {
            continue;
        }
        let (x, y) = (i % alpha.w, i / alpha.w);
        l = l.min(x);
        t = t.min(y);
        r = r.max(x + 1);
        b = b.max(y + 1);
    }
    (r > l).then_some([l, t, r, b])
}
/// 先验证中央区域开阔，再分别定位四壁，换算到源页面。
pub(super) fn opening(alpha: &Pixels, bbox: Box4, cut_top: bool, cut_bottom: bool) -> Option<Box4> {
    if alpha.c != 1 || alpha.w.min(alpha.h) < 16 || cut_top && cut_bottom {
        return None;
    }
    let [l, t, r, b] = ink_bounds(alpha)?;
    let (w, h) = (r - l, b - t);
    if w.min(h) < 16 {
        return None;
    }
    let ink = |x: usize, y: usize| alpha.data[(t + y) * alpha.w + l + x] >= 32;
    let (bx, by) = (w.div_ceil(5), h.div_ceil(5));
    let (mut all, mut center) = (0, 0);
    let mut cols = vec![0; w];
    for y in 0..h {
        let mut row = 0;
        for (x, col) in cols.iter_mut().enumerate() {
            if !ink(x, y) {
                continue;
            }
            all += 1;
            if x >= bx && x < w - bx && y >= by && y < h - by {
                *col += 1;
                row += 1;
                center += 1;
            }
        }
        if row as f64 > 0.26 * (w - 2 * bx) as f64 {
            return None;
        }
    }
    if !(0.02..=0.36).contains(&(all as f64 / (w * h) as f64))
        || center as f64 > 0.02 * ((w - 2 * bx) * (h - 2 * by)) as f64
        || cols.iter().any(|&n| n as f64 > 0.26 * (h - 2 * by) as f64)
    {
        return None;
    }
    let left = wall(h - 2 * by, bx, false, |i, j| ink(j, i + by))?;
    let right = wall(h - 2 * by, bx, false, |i, j| ink(w - 1 - j, i + by))?;
    let corners = |y: usize| {
        (0..bx).any(|x| ink(x, y) || ink(x, y + 1))
            && (w - bx..w).any(|x| ink(x, y) || ink(x, y + 1))
    };
    let top = wall(w - 2 * bx, by, true, |i, j| ink(i + bx, j))
        .or_else(|| (cut_top && t <= 1 && corners(0)).then_some(0.))?;
    let bottom = wall(w - 2 * bx, by, true, |i, j| ink(i + bx, h - 1 - j))
        .or_else(|| (cut_bottom && b >= alpha.h - 1 && corners(h - 2)).then_some(0.))?;
    let (dx, dy) = (
        (bbox[2] - bbox[0]) / alpha.w as f64,
        (bbox[3] - bbox[1]) / alpha.h as f64,
    );
    Some([
        bbox[0] + (l as f64 + left) * dx,
        bbox[1] + (t as f64 + top) * dy,
        bbox[0] + (r as f64 - right) * dx,
        bbox[1] + (b as f64 - bottom) * dy,
    ])
}
/// 校验屏幕与可见开口四边的留白范围，允许少量压边。
pub fn fits(opening: Box4, screen: Box4) -> bool {
    let (w, h) = (opening[2] - opening[0], opening[3] - opening[1]);
    if w <= 0. || h <= 0. || screen[2] - screen[0] < 0.83 * w || screen[3] - screen[1] < 0.77 * h {
        return false;
    }
    (0..4).all(|i| {
        let gap = if i < 2 {
            screen[i] - opening[i]
        } else {
            opening[i] - screen[i]
        };
        let (span, limit) = if i % 2 == 0 { (w, 0.09) } else { (h, 0.14) };
        (-0.05 * span..=limit * span).contains(&gap)
    })
}
