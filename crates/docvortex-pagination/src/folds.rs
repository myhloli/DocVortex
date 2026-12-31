//! 只在两个以上重复贯穿边、两侧留白和各面内容证据成立时拆开横向折页。
use super::*;
use docvortex_core::median;

/// 在原分辨率上检查分隔带两侧，排除连续照片、贯穿文字和跨栏表格。
fn clear(rgb: &[u8], w: usize, h: usize, left: usize, right: usize) -> bool {
    let margin = ((h as f64 * 0.004).round_ties_even() as usize).max(3);
    if left < margin || right + margin > w {
        return false;
    }
    for x in [left - margin, right] {
        let middle = x + margin / 2;
        let bg = [0, 1, 2].map(|c| {
            median(
                (0..h)
                    .map(|y| rgb[(y * w + middle) * 3 + c] as f64)
                    .collect(),
            )
        });
        if bg.iter().sum::<f64>() / 3. < 160. {
            return false;
        }
        let mut previous = None;
        let mut ink = 0;
        for y in 0..h {
            let start = (y * w + x) * 3;
            let mut totals = [0usize; 3];
            let (mut min, mut max) = (765, 0);
            for p in rgb[start..start + margin * 3].as_chunks::<3>().0 {
                let sum = p[0] as usize + p[1] as usize + p[2] as usize;
                min = min.min(sum);
                max = max.max(sum);
                for j in 0..3 {
                    totals[j] += p[j] as usize
                }
            }
            if max - min > 285 {
                return false;
            }
            let row = totals.map(|s| s as f64 / margin as f64);
            let gray = row.iter().sum::<f64>() / 3.;
            let colored = (0..3).any(|j| (row[j] - bg[j]).abs() > 55.);
            if colored || previous.is_some_and(|p: f64| (p - gray).abs() > 28.) {
                ink += 1;
                if ink as f64 > h as f64 * 0.06 || (h / 6..h - h.div_ceil(6)).contains(&y) {
                    return false;
                }
            }
            previous = Some(gray);
        }
    }
    true
}
/// 等分行组时把余数依次交给前几组，与原始采样带边界一致。
fn bands(rows: usize, n: usize) -> impl Iterator<Item = std::ops::Range<usize>> {
    let start = move |i: usize| i * (rows / n) + i.min(rows % n);
    (0..n).map(move |i| start(i)..start(i + 1))
}
/// 以分组边缘支持率查找折痕，候选超限、间距异常或缺失连续正文时保留整图。
pub(super) fn find(
    rgb: &[u8],
    w: usize,
    h: usize,
    o: &ImagePaginationOptions,
) -> Option<Vec<usize>> {
    let rows = 768.min(h).min(o.max_analysis_pixels / w);
    if rows < 100 || o.max_pages < 3 {
        return None;
    }
    let step = (h - 1) as f64 / (rows - 1) as f64;
    let mut edges = Vec::with_capacity(rows);
    let gray = |p: &[u8; 3]| p[0] / 4 + p[1] / 2 + p[2] / 4;
    for i in 0..rows {
        let y = if i == rows - 1 {
            h - 1
        } else {
            (i as f64 * step) as usize
        };
        let row = rgb[y * w * 3..(y + 1) * w * 3].as_chunks::<3>().0;
        edges.push(
            row.windows(2)
                .map(|p| u8::from(gray(&p[0]).abs_diff(gray(&p[1])) > 28))
                .collect::<Vec<_>>(),
        );
    }
    let mut votes = vec![0u8; w - 1];
    for band in bands(rows, 10) {
        let mut hits = vec![0usize; w - 1];
        for row in &edges[band.clone()] {
            for (n, &e) in hits.iter_mut().zip(row) {
                *n += e as usize
            }
        }
        for (v, n) in votes.iter_mut().zip(hits) {
            *v += u8::from(n as f64 / band.len() as f64 > 0.22)
        }
    }
    let positions: Vec<_> = (1..w)
        .filter(|&x| {
            votes[x - 1] >= 7
                && x as f64 > h as f64 * 0.28
                && (x as f64) < w as f64 - h as f64 * 0.28
        })
        .collect();
    if positions.is_empty() || positions.len() > o.max_candidates {
        return None;
    }
    let mut cuts = vec![0];
    let threshold = h as f64 * 0.012;
    for group in positions.chunk_by(|&a, &b| (b - a) as f64 <= threshold) {
        let (l, r) = (group[0], *group.last()?);
        if (r - l) as f64 <= threshold && clear(rgb, w, h, l, r) {
            cuts.push((l + r) / 2)
        }
    }
    if cuts.len() < 3 || cuts.len() > o.max_pages {
        return None;
    }
    cuts.push(w);
    let widths: Vec<_> = cuts.windows(2).map(|v| (v[1] - v[0]) as f64).collect();
    let inner = &widths[1..widths.len() - 1];
    let pitch = median(inner.to_vec());
    if !(0.32 * h as f64..=0.95 * h as f64).contains(&pitch)
        || inner.iter().any(|x| (x - pitch).abs() > pitch * 0.06)
        || widths.iter().any(|&x| x < pitch * 0.85 || x > 1.5 * pitch)
    {
        return None;
    }
    let inset = (pitch * 0.04) as usize;
    let mut occupied = vec![false; rows];
    for pair in cuts.windows(2) {
        let span = pair[0] + inset..(pair[1] - inset).min(w - 1);
        let mut evidence = 0;
        for band in bands(rows, 5) {
            let mut total = 0usize;
            for i in band.clone() {
                let n: usize = edges[i][span.clone()].iter().map(|&x| x as usize).sum();
                total += n;
                occupied[i] |= n > 0;
            }
            if total as f64 / (span.len() * band.len()) as f64 > 0.005 {
                evidence += 1
            }
        }
        if evidence < 2 {
            return None;
        }
    }
    let alive = occupied
        .iter()
        .enumerate()
        .filter_map(|(i, &b)| b.then_some(i))
        .collect::<Vec<_>>();
    if alive
        .windows(2)
        .any(|r| (r[1] - r[0]) as f64 > rows as f64 * 0.08)
    {
        return None;
    }
    Some(cuts)
}
