//! 跨栏正文的判别。按每行墨迹覆盖的离散区间扫描空白带，不分配页面宽度乘行数的稠密阵列。
use super::*;
struct Letter {
    b: Box4,
    baseline: f64,
    em: f64,
    alpha: bool,
}
type Run = (usize, usize);
/// 逐行合并相邻投影，确保重叠字符在同一列只贡献一次。
fn marked(row: &[&Letter], left: f64, step: f64, bins: usize) -> Vec<Run> {
    let mut spans = row
        .iter()
        .map(|c| {
            (
                ((c.b[0] - left) / step) as usize,
                (((c.b[2] - left) / step).ceil() as usize).min(bins),
            )
        })
        .filter(|&(a, b)| b > a)
        .collect::<Vec<_>>();
    spans.sort_unstable();
    let mut runs: Vec<Run> = vec![];
    for (l, r) in spans {
        if let Some(p) = runs.last_mut()
            && p.1 >= l
        {
            p.1 = p.1.max(r)
        } else {
            runs.push((l, r))
        }
    }
    runs
}
/// 扫描覆盖数变化的边界，保留最多一成基线有墨迹的横向连续区间。
fn free(ink: &[Vec<Run>], bins: usize) -> Vec<Run> {
    let mut edges = BTreeMap::<usize, i64>::from([(0, 0), (bins, 0)]);
    for &(l, r) in ink.iter().flatten() {
        *edges.entry(l).or_default() += 1;
        *edges.entry(r).or_default() -= 1;
    }
    let mut out: Vec<Run> = vec![];
    let mut left = 0;
    let mut n = 0;
    for (right, delta) in edges {
        if right > left && 10 * n <= ink.len() as i64 {
            if let Some(prev) = out.last_mut()
                && prev.1 == left
            {
                prev.1 = right
            } else {
                out.push((left, right))
            }
        }
        n += delta;
        left = right;
    }
    out
}
/// 只接受足够宽且两侧均有文字的贯通栏沟，每个正文列都必须有足量字母。
fn collapsed(chars: &[Letter], bounds: Box4, w: f64) -> bool {
    let mut local = chars
        .iter()
        .filter(|p| geo::contains(bounds, geo::center(p.b)))
        .collect::<Vec<_>>();
    if local.len() < 192 {
        return false;
    }
    let h = median(local.iter().map(|p| p.em).collect());
    if !(0.25..=100.).contains(&h) {
        return false;
    }
    local.sort_by(|a, b| a.baseline.total_cmp(&b.baseline));
    let mut rest = local.as_slice();
    let mut rows = vec![];
    while let Some(first) = rest.first() {
        let end = rest.partition_point(|p| p.baseline - first.baseline <= 0.22 * h);
        rows.push(&rest[..end]);
        rest = &rest[end..];
    }
    if rows.len() < 8 {
        return false;
    }
    let step = h / 16.;
    let bins = ((width(bounds) / step).ceil() as usize).saturating_add(1);
    let ink = rows
        .iter()
        .map(|r| marked(r, bounds[0], step, bins))
        .collect::<Vec<_>>();
    let mut cuts = vec![];
    for (start, end) in free(&ink, bins) {
        if !(0.18 * h..=2.5 * h).contains(&((end - start) as f64 * step))
            || start.min(bins - end) as f64 * step < 0.1 * w
        {
            continue;
        }
        let bilateral = ink
            .iter()
            .filter(|row| {
                row.iter()
                    .any(|&(a, b)| a < start && b > start.saturating_sub(9))
                    && row
                        .iter()
                        .any(|&(a, b)| a < end.saturating_add(9) && b > end)
            })
            .count();
        if bilateral as f64 / rows.len() as f64 >= 0.7 {
            cuts.push(bounds[0] + (start as f64 + end as f64) * step / 2.)
        }
    }
    if cuts.len() < 2 {
        return false;
    }
    let widths = std::iter::once(&bounds[0])
        .chain(&cuts)
        .zip(cuts.iter().chain([&bounds[2]]))
        .map(|(l, r)| r - l)
        .collect::<Vec<_>>();
    if widths.iter().any(|&x| x < 0.1 * w) {
        return false;
    }
    let populated = rows
        .iter()
        .filter(|row| {
            let mut lanes = vec![(0, f64::INFINITY, f64::NEG_INFINITY); widths.len()];
            for c in row.iter() {
                let slot = &mut lanes[cuts.partition_point(|&v| v < geo::center(c.b)[0])];
                slot.0 += usize::from(c.alpha);
                slot.1 = slot.1.min(c.b[0]);
                slot.2 = slot.2.max(c.b[2]);
            }
            lanes
                .iter()
                .zip(&widths)
                .all(|(&(n, l, r), &w)| n >= 8 && r - l >= 0.65 * w)
        })
        .count();
    populated as f64 >= 0.8 * rows.len() as f64
}
/// 只有宽幅正文含八行以上时才读取一次物理字符。
pub(super) fn risk(bs: &[Block], source: &dyn Evidence) -> Result<Option<Risk>> {
    let mut candidates = bs
        .iter()
        .filter(|p| {
            p.k == "text"
                && p.upright()
                && p.line_count() >= 8
                && width(p.b) >= 0.6
                && depth(p.b) >= 0.045
        })
        .peekable();
    if candidates.peek().is_none() {
        return Ok(None);
    }
    let size = source.size()?;
    let chars = source
        .lines()?
        .iter()
        .flat_map(|l| &l.spans)
        .flat_map(|s| &s.chars)
        .filter_map(|c| {
            let y = c.origin?[1];
            (!c.text.trim_matches(ucd::is_space).is_empty() && c.font.size > 0.).then(|| Letter {
                b: ink(c),
                baseline: y,
                em: c.font.size,
                alpha: c.text.chars().all(ucd::is_alpha),
            })
        })
        .collect::<Vec<_>>();
    for p in candidates {
        if collapsed(&chars, absolute(p.b, size), size[0]) {
            return Ok(Some((
                30,
                format!("同一正文框跨越多条贯通栏沟，区域 {}", p.original_box()),
            )));
        }
    }
    Ok(None)
}
