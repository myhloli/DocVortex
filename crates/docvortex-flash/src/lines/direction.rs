//! 显式几何路径中的斜行过滤。只删除原点轨迹和墨迹共同支持的完整斜行。
use super::*;
use std::borrow::Cow;
#[derive(Clone, Copy)]
struct Glyph {
    i: usize,
    p: Size,
    b: Box4,
    angle: f64,
    scale: f64,
}
/// 四个直角方向各保留两度误差。
fn diagonal(angle: f64) -> bool {
    angle.min((angle - 90.).abs()).min(180. - angle) > 2.
}
/// 允许方向相反但共线的两个字形。
fn parallel(a: f64, b: f64) -> bool {
    let d = (a - b).abs();
    d.min(180. - d) <= 2.
}
/// 排除自动生成、不可见、缺失定位或没有足够旋转的字符。
fn glyph(i: usize, c: &Char, rotation: i32) -> Option<Glyph> {
    if c.text.is_empty()
        || c.is_generated == Some(true)
        || matches!(c.text_render_mode, Some(3 | 7))
        || !c.rotation.is_finite()
    {
        return None;
    }
    let angle = (c.rotation.to_degrees().rem_euclid(360.) + rotation as f64).rem_euclid(180.);
    if !diagonal(angle) {
        return None;
    }
    let p = c.origin?;
    let b = geo::normalize(c.tight_bbox.flatten(), false)?;
    if !p.into_iter().chain(b).all(f64::is_finite) || !geo::nonempty(b) {
        return None;
    }
    Some(Glyph {
        i,
        p,
        b,
        angle,
        scale: (b[2] - b[0]).min(b[3] - b[1]),
    })
}
/// 逐项补偿舍入误差，防止靠近斜率阈值时被误判。
fn sum(xs: impl Iterator<Item = f64>) -> f64 {
    let mut parts = Vec::<f64>::new();
    for mut x in xs {
        let mut n = 0;
        for i in 0..parts.len() {
            let mut y = parts[i];
            if x.abs() < y.abs() {
                std::mem::swap(&mut x, &mut y)
            }
            let hi = x + y;
            let low = y - (hi - x);
            if low != 0. {
                parts[n] = low;
                n += 1
            }
            x = hi
        }
        parts.truncate(n);
        parts.push(x);
    }
    parts.into_iter().sum()
}
/// 投影到由初始字形确定的局部基线和法线。
fn project(p: Size, base: Size, angle: f64) -> Size {
    let (s, c) = angle.to_radians().sin_cos();
    let (x, y) = (p[0] - base[0], p[1] - base[1]);
    [x * c + y * s, -x * s + y * c]
}
/// 至少四个独立原点支持主轴方向，且墨迹带宽没有超出单行允许范围。
fn proven(rows: &[Glyph]) -> Option<f64> {
    if rows.len() < 4 {
        return None;
    }
    let mut points = Vec::with_capacity(4);
    for r in rows {
        if !points.contains(&r.p) {
            points.push(r.p);
            if points.len() == 4 {
                break;
            }
        }
    }
    if points.len() < 4 {
        return None;
    }
    let scale = median(rows.iter().map(|r| r.scale).collect());
    let mean = |i: usize| sum(rows.iter().map(|r| r.p[i])) / rows.len() as f64;
    let (x, y) = (mean(0), mean(1));
    let off = rows
        .iter()
        .map(|r| (r.p[0] - x, r.p[1] - y))
        .collect::<Vec<_>>();
    let xx = sum(off.iter().map(|(u, _)| u * u));
    let yy = sum(off.iter().map(|(_, v)| v * v));
    let xy = sum(off.iter().map(|(u, v)| u * v));
    if ![xx, yy, xy].into_iter().all(f64::is_finite) {
        return None;
    }
    let theta = 0.5 * (2. * xy).atan2(xx - yy);
    let angle = theta.to_degrees().rem_euclid(180.);
    if !diagonal(angle) || !rows.iter().all(|r| parallel(r.angle, angle)) {
        return None;
    }
    let (s, c) = theta.sin_cos();
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for (u, v) in off {
        if (-u * s + v * c).abs() > 0.25 * scale {
            return None;
        }
        let at = u * c + v * s;
        lo = lo.min(at);
        hi = hi.max(at)
    }
    let span = hi - lo;
    let bb = rows.iter().map(|r| r.b).reduce(geo::union_pair)?;
    if span < 3. * scale
        || bb[2] - bb[0] < span * c.abs() - 0.5 * scale
        || bb[3] - bb[1] < span * s.abs() - 0.5 * scale
    {
        return None;
    }
    lo = f64::INFINITY;
    hi = f64::NEG_INFINITY;
    let mut widths = vec![];
    for r in rows {
        let b = r.b;
        for u in [b[0], b[2]] {
            for v in [b[1], b[3]] {
                let d = -(u - x) * s + (v - y) * c;
                lo = lo.min(d);
                hi = hi.max(d);
            }
        }
        widths.push(s.abs() * (b[2] - b[0]) + c.abs() * (b[3] - b[1]))
    }
    (hi - lo <= median(widths) + 0.5 * scale).then_some(scale)
}
/// 只认领处于同一斜行范围内的原始空格。
fn finish(group: &mut Vec<Glyph>, spaces: &mut Vec<Glyph>, excluded: &mut HashSet<usize>) {
    if let Some(scale) = proven(group) {
        excluded.extend(group.iter().map(|r| r.i));
        let first = group[0];
        let mut lo = 0_f64;
        let mut hi = 0_f64;
        for r in group.iter() {
            let t = project(r.p, first.p, first.angle)[0];
            lo = lo.min(t);
            hi = hi.max(t)
        }
        for r in spaces.iter() {
            let [x, y] = project(r.p, first.p, first.angle);
            if parallel(r.angle, first.angle)
                && (lo - 6. * scale..=hi + 6. * scale).contains(&x)
                && y.abs() <= 0.25 * scale
            {
                excluded.insert(r.i);
            }
        }
    }
    spaces.clear();
    group.clear();
}
/// 依次检查字符邻接约束；没有斜行时直接借用原始字符切片。
pub(crate) fn filter(chars: &[Char], rotation: i32) -> Cow<'_, [Char]> {
    let mut group = Vec::<Glyph>::new();
    let mut spaces = vec![];
    let mut excluded = HashSet::new();
    for (i, c) in chars.iter().enumerate() {
        if rotation % 90 == 0 && c.rotation == 0. && group.is_empty() && spaces.is_empty() {
            continue;
        }
        if matches!(c.text.as_str(), "\n" | "\r" | "\x02") {
            finish(&mut group, &mut spaces, &mut excluded);
            continue;
        }
        if c.text.chars().all(ucd::is_space) {
            spaces.extend(glyph(i, c, rotation));
            continue;
        }
        if c.is_generated == Some(true) {
            continue;
        }
        let Some(r) = glyph(i, c, rotation) else {
            finish(&mut group, &mut spaces, &mut excluded);
            continue;
        };
        if let Some(prev) = group.last() {
            let angle = group[0].angle;
            let [along, across] = project(r.p, prev.p, angle);
            let scale = r.scale.max(prev.scale);
            if !parallel(r.angle, angle) || along.abs() > 6. * scale || across.abs() > 0.5 * scale {
                finish(&mut group, &mut spaces, &mut excluded)
            }
        }
        group.push(r)
    }
    finish(&mut group, &mut spaces, &mut excluded);
    if excluded.is_empty() {
        Cow::Borrowed(chars)
    } else {
        Cow::Owned(
            chars
                .iter()
                .enumerate()
                .filter(|(i, _)| !excluded.contains(i))
                .map(|(_, c)| c.clone())
                .collect(),
        )
    }
}
