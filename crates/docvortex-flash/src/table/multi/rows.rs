//! 用记录键连续段和物理横带共同决定逻辑行，保留交错基线的互斥列证据。
use super::*;
pub(super) struct Body {
    pub groups: Vec<Vec<usize>>,
    pub y: Vec<f64>,
    pub key: usize,
}
/// 以表头下方首个完整行作为锚点，横线不足时取相邻视觉行中心的中点。
pub(super) fn boundary(t: &Text, hyp: &Columns, lines: &[Rule], [w, h]: Size) -> Option<f64> {
    if t.rows.len() < 3 {
        return None;
    }
    let hint = t.rows[1..]
        .iter()
        .find(|r| r.tokens.len() + 1 == hyp.x.len())
        .unwrap_or(&t.rows[1]);
    let y = geo::center(hint.bbox)[1];
    let edge = if let Some(c) = internal(lines, w, h)
        .filter(|&p| p < y)
        .max_by(f64::total_cmp)
    {
        c
    } else if hyp.evidence != "rule_band" {
        return Some((geo::center(t.rows[0].bbox)[1] + geo::center(t.rows[1].bbox)[1]) / 2.);
    } else {
        (geo::center(t.rows[hint.row_index.checked_sub(1)?].bbox)[1] + y) / 2.
    };
    (t.rows[0].bbox[3] - 0.5 <= edge && edge <= t.rows.last()?.bbox[1] + 0.5).then_some(edge)
}
/// 优先识别重复的首列；首列稀疏时寻找出现频率足够高的独立列段。
fn key_column(occ: &[&HashSet<usize>], cols: usize) -> (usize, usize) {
    let stats = (0..cols)
        .map(|c| {
            let flags = occ.iter().map(|row| row.contains(&c)).collect::<Vec<_>>();
            let runs = flags.chunk_by(|a, b| a == b).filter(|p| p[0]).count();
            (c, runs, flags.iter().filter(|&&x| x).count())
        })
        .collect::<Vec<_>>();
    let max = stats.iter().map(|v| v.2).max().unwrap_or(0);
    let chosen = if stats[0].2 * 5 >= occ.len() * 4 {
        &stats[0]
    } else if let Some(v) = stats.iter().find(|v| v.1 >= 3 && v.2 * 5 >= max * 3) {
        v
    } else if let Some(v) = stats
        .iter()
        .rev()
        .filter(|v| v.1 >= 3)
        .max_by_key(|v| (v.1, v.2))
    {
        v
    } else if stats[0].2 >= 2 {
        &stats[0]
    } else {
        stats.iter().find(|v| v.2 == max).unwrap()
    };
    (chosen.0, chosen.1)
}
/// 首列出现、中断、重新出现时判断是否会产生无法证实的纵向合并。
fn descriptor<'a>(
    occ: impl IntoIterator<Item = &'a HashSet<usize>>,
    except: Option<usize>,
) -> bool {
    let (mut seen, mut gap) = (false, false);
    for row in occ {
        if row.contains(&0) {
            if gap {
                return true;
            }
            seen = true
        } else if seen && !(row.len() == 1 && except.is_some_and(|i| row.contains(&i))) {
            gap = true
        }
    }
    false
}
/// 按键所在行拆分每个物理带，居中键两侧的对应说明归属于同一条记录。
fn split(rows: &[&Row], key: usize, occ: &[HashSet<usize>], short: bool) -> Vec<Vec<usize>> {
    let mut anchors = rows
        .iter()
        .enumerate()
        .filter_map(|(i, r)| occ[r.row_index].contains(&key).then_some(i))
        .collect::<Vec<_>>();
    if anchors.is_empty() {
        return vec![];
    }
    let mut leading = HashMap::new();
    if short {
        anchors = anchors.chunk_by(|a, b| *b == a + 1).map(|g| g[0]).collect()
    } else {
        for (i, &a) in anchors.iter().enumerate() {
            if a == 0 || a + 1 >= rows.len() {
                continue;
            }
            let (l, k, r) = (rows[a - 1], rows[a], rows[a + 1]);
            let left = &occ[l.row_index];
            if left.is_empty() || *left != occ[r.row_index] || !left.is_disjoint(&occ[k.row_index])
            {
                continue;
            }
            if (geo::center(l.bbox)[1] + geo::center(r.bbox)[1] - 2. * geo::center(k.bbox)[1]).abs()
                <= 0.5 * height(k.bbox)
            {
                leading.insert(a - 1, i);
            }
        }
    }
    let mut groups = vec![vec![]; anchors.len()];
    for (i, row) in rows.iter().enumerate() {
        let owner = leading
            .get(&i)
            .copied()
            .unwrap_or_else(|| anchors.partition_point(|&a| a <= i).saturating_sub(1));
        groups[owner].push(row.row_index)
    }
    groups.retain(|g| !g.is_empty());
    groups
}
/// 如果相邻组的错落行在物理上连通则不能按文字行断开。
fn intersects(t: &Text, rows: &[&Row], groups: &[Vec<usize>], occ: &[HashSet<usize>]) -> bool {
    if groups.len() < 2 {
        return false;
    }
    let em = t.median_glyph_height;
    if groups.windows(2).any(|p| {
        p[0].iter().any(|&a| {
            p[1].iter()
                .any(|&b| ruled::interleave(&t.rows[a], &t.rows[b], occ, em))
        })
    }) {
        return true;
    }
    let owner = groups
        .iter()
        .enumerate()
        .flat_map(|(i, g)| g.iter().map(move |&id| (id, i)))
        .collect::<HashMap<_, _>>();
    rows.windows(3).any(|p| {
        let (a, m, b) = (p[0].row_index, p[1].row_index, p[2].row_index);
        if owner[&a] == owner[&m] && owner[&a] == owner[&b] {
            return false;
        }
        let center = &occ[m];
        center
            .iter()
            .any(|i| !occ[a].contains(i) && !occ[b].contains(i))
            && occ[a].intersection(&occ[b]).any(|i| !center.contains(i))
            && [p[0], p[2]]
                .iter()
                .all(|r| r.bbox[3].min(p[1].bbox[3]) - r.bbox[1].max(p[1].bbox[1]) >= 0.2 * em)
    })
}
/// 检查叶子列内是否仍有反复出现的纵向空隙，防止少算一列。
fn missing(t: &Text, hyp: &Columns, units: &[Vec<&Row>]) -> bool {
    let gaps = ruled::corridors(t, *hyp.x.last().unwrap(), units);
    let tol = (0.03 * t.median_glyph_width).max(0.15);
    hyp.x.windows(2).enumerate().any(|(i, p)| {
        let l = if hyp.physical.contains(&i) {
            p[0] + tol
        } else {
            p[0]
        };
        let r = if hyp.physical.contains(&(i + 1)) {
            p[1] - tol
        } else {
            p[1]
        };
        gaps.iter().any(|&(a, b)| l < a && b < r)
    })
}
/// 结合物理带和键列生成正文分组，返回无重叠的连续逻辑行边界。
pub(super) fn body(
    t: &Text,
    hyp: &Columns,
    lines: &[Rule],
    edge: f64,
    [w, h]: Size,
    d: &mut Value,
) -> Choice<Body> {
    let rows = t
        .rows
        .iter()
        .filter(|r| geo::center(r.bbox)[1] > edge)
        .collect::<Vec<_>>();
    if rows.len() < 2 {
        return Err("logical_rows");
    }
    let occ = occupancy(t, &hyp.x);
    let occupied = rows.iter().map(|r| &occ[r.row_index]).collect::<Vec<_>>();
    let cols = hyp.x.len() - 1;
    let ruled = hyp.evidence == "rule_band";
    let last = geo::center(rows[rows.len() - 1].bbox)[1];
    if ruled
        && !internal(lines, w, h).any(|v| edge + 0.5 < v && v < last)
        && descriptor(occupied.iter().copied(), Some(cols - 1))
    {
        return Err("ambiguous_body_rowspan");
    }
    let (key, runs) = key_column(&occupied, cols);
    let flags = occupied
        .iter()
        .map(|row| row.contains(&key))
        .collect::<Vec<_>>();
    let mut lengths = [vec![], vec![]];
    for p in flags.chunk_by(|a, b| a == b) {
        lengths[usize::from(p[0])].push(p.len() as f64)
    }
    let [gaps, active] = lengths;
    let keyed = hyp.evidence == "keyed_record";
    let short = keyed
        && runs >= 3
        && !active.is_empty()
        && median(active) <= 2.
        && !gaps.is_empty()
        && median(gaps) >= 2.;
    if keyed && !short {
        return Err("record_key_support");
    }
    let mut bands = vec![];
    let mut groups = vec![];
    let rails = unique(
        internal(lines, w, h)
            .filter(|&v| v > edge + 0.5)
            .chain([edge, h]),
    );
    for p in rails.windows(2).filter(|p| p[1] - p[0] > 0.5) {
        let band = rows
            .iter()
            .copied()
            .filter(|r| (p[0]..=p[1]).contains(&geo::center(r.bbox)[1]))
            .collect::<Vec<_>>();
        if band.is_empty() {
            continue;
        }
        let g = split(&band, key, &occ, short);
        if ruled && intersects(t, &band, &g, &occ) {
            return Err("intra_band_overlap_split");
        }
        groups.extend(g);
        bands.push(band);
    }
    if groups.len() < 2 {
        return Err("logical_rows");
    }
    let extents = groups
        .iter()
        .map(|g| union(g.iter().map(|&i| t.rows[i].bbox)))
        .collect::<Vec<_>>();
    let mut y = vec![edge];
    for p in extents.windows(2) {
        y.push(if p[0][3] <= p[1][1] {
            (p[0][3] + p[1][1]) / 2.
        } else {
            (geo::center(p[0])[1] + geo::center(p[1])[1]) / 2.
        })
    }
    y.push(h);
    if !increasing(&y) {
        return Err("logical_rows");
    }
    d["key_col"] = json!(key);
    d["key_runs"] = json!(runs);
    d["group_short_key_runs"] = json!(short);
    d["logical_body_rows"] = json!(groups.len());
    d["body_groups"] = json!(groups);
    if !ruled {
        bands = groups
            .iter()
            .map(|g| g.iter().map(|&i| &t.rows[i]).collect())
            .collect()
    }
    if missing(t, hyp, &bands) {
        return Err("unmodeled_column_corridor");
    }
    let logical = groups
        .iter()
        .map(|g| {
            g.iter()
                .flat_map(|&i| occ[i].iter().copied())
                .collect::<HashSet<_>>()
        })
        .collect::<Vec<_>>();
    if hyp.evidence != "filled_record" && descriptor(&logical, None) {
        return Err("ambiguous_body_rowspan");
    }
    Ok(Body { groups, y, key })
}
impl Body {
    /// 有重复底色且键列位于内部时，首列的空白延续至下一条有字记录。
    pub fn append(&self, t: &Text, hyp: &Columns, offset: usize, out: &mut Vec<Spec>) {
        let x = &hyp.x;
        let y = &self.y;
        let n = self.groups.len();
        let mut spans = HashMap::new();
        if hyp.evidence == "filled_record" && self.key > 0 {
            let first = t
                .glyphs
                .iter()
                .filter(|g| (x[0]..=x[1]).contains(&geo::center(g.bbox)[0]))
                .map(|g| g.visual_row)
                .collect::<HashSet<_>>();
            let occupied = self
                .groups
                .iter()
                .enumerate()
                .filter_map(|(i, g)| g.iter().any(|v| first.contains(v)).then_some(i))
                .chain([n])
                .collect::<Vec<_>>();
            for p in occupied.windows(2) {
                spans.insert(p[0], p[1]);
            }
        }
        let mut covered = 0;
        for i in 0..n {
            for c in 0..x.len() - 1 {
                if c == 0 && i < covered {
                    continue;
                }
                let end = if c == 0 {
                    covered = spans.get(&i).copied().unwrap_or(i + 1);
                    covered
                } else {
                    i + 1
                };
                let mut s = spec(x, y, i, c, end, c + 1);
                s.row += offset;
                out.push(s)
            }
        }
    }
}
