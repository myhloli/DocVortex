//! 合并表边重线及无字的窄带，并严格保留每一条物理线的唯一归属。
use super::*;
use rules::Evidence;
#[derive(Serialize)]
pub(super) struct Track {
    pub coordinate: f64,
    pub aliases: Vec<f64>,
    #[serde(skip)]
    indices: Vec<usize>,
    #[serde(skip)]
    segments: Vec<(f64, f64)>,
    #[serde(skip)]
    strict: Vec<(f64, f64)>,
}
impl Track {
    /// 同时索引严格坐标与含别名的线段，以便识别仅靠别名补回的分隔线。
    fn new(e: &Evidence, axis: u8, coordinate: f64, aliases: Vec<f64>) -> Self {
        let mut t = Self {
            coordinate,
            aliases,
            indices: vec![],
            segments: vec![],
            strict: vec![],
        };
        for (i, &(o, c, a, b)) in e.rules.iter().enumerate() {
            if o != axis {
                continue;
            }
            if (c - coordinate).abs() <= e.snap {
                t.strict.push((a, b))
            }
            if t.aliases.iter().any(|p| (c - p).abs() <= e.snap) {
                t.indices.push(i);
                t.segments.push((a, b))
            }
        }
        t
    }
    /// 多个原始位置共同证明的边覆盖比例。
    pub fn cover(&self, a: f64, b: f64) -> f64 {
        kernel::coverage(&self.segments, a, b)
    }
    /// 单独考察规范位置，忽略向两侧合并的别名。
    pub fn strict(&self, a: f64, b: f64) -> f64 {
        kernel::coverage(&self.strict, a, b)
    }
    /// 返回所有原始坐标之间的最大距离。
    pub fn span(&self) -> f64 {
        self.aliases[self.aliases.len() - 1] - self.aliases[0]
    }
    /// 外框的两条独立物理线不能当作同一边缘的重影。
    fn distinct(&self, b: &Self) -> bool {
        !self.indices.is_empty()
            && !b.indices.is_empty()
            && self
                .indices
                .iter()
                .all(|i| b.indices.binary_search(i).is_err())
    }
}
/// 仅有重复行列特征的矩形组才作为格线证据。
pub(super) fn repeated(e: &Evidence, x: &[f64], y: &[f64]) -> bool {
    if x.len() < 3 || y.len() < 3 {
        return false;
    }
    let mut count = 0;
    for (o, p, q) in [(V, x, y), (H, y, x)] {
        let mut repeated = false;
        for (i, &v) in p.iter().enumerate() {
            let t = Track::new(e, o, v, vec![v]);
            let n = q
                .windows(2)
                .filter(|p| t.cover(p[0], p[1]) >= COVER)
                .count();
            count += n;
            repeated |= i > 0 && i + 1 < p.len() && n >= 2;
        }
        if !repeated {
            return false;
        }
    }
    count as f64 / ((x.len() - 1) * y.len() + (y.len() - 1) * x.len()) as f64 >= COVER
}
/// 取一段轨道的所有原始坐标，消除边框坐标的重复记录。
fn aliases(tracks: &[Track], edge: Option<f64>) -> Vec<f64> {
    let mut a = tracks
        .iter()
        .flat_map(|t| t.aliases.iter().copied())
        .chain(edge)
        .collect::<Vec<_>>();
    a.sort_by(f64::total_cmp);
    a.dedup();
    a
}
/// 两边之间没有字形中心且宽度不足时，才考虑合并。
fn narrow(pair: &[Track], centers: &[f64], limit: f64) -> bool {
    let (l, r) = (pair[0].coordinate, pair[1].coordinate);
    r - l <= limit && !centers.iter().any(|&c| l < c && c < r)
}
/// 先吸附外边框，随后逐条折叠无字窄带。两次折叠的累积跨度也必须在容差以内。
fn canonical(e: &Evidence, p: &[f64], centers: &[f64], axis: u8) -> Choice<(Vec<Track>, usize)> {
    let (extent, separator, minimum) = if axis == V {
        (e.size[0], e.size[1], 3)
    } else {
        (e.size[1], e.size[0], 2)
    };
    let mut tracks = p
        .iter()
        .map(|&x| Track::new(e, axis, x, vec![x]))
        .collect::<Vec<_>>();
    for edge in [0., extent] {
        let Some(closest) = tracks
            .iter()
            .map(|t| t.coordinate)
            .filter(|x| (x - edge).abs() <= e.halo)
            .min_by(|a, b| (a - edge).abs().total_cmp(&(b - edge).abs()))
        else {
            continue;
        };
        let mut ids = tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                (t.coordinate - edge).abs() <= e.halo && (t.coordinate - closest).abs() <= e.snap
            })
            .map(|v| v.0);
        let Some(first) = ids.next() else { continue };
        let last = ids.next_back().unwrap_or(first);
        let all = aliases(&tracks[first..=last], Some(edge));
        tracks.splice(first..=last, [Track::new(e, axis, edge, all)]);
    }
    let mut outer = 0;
    let merged = |pair: &[Track]| {
        let all = aliases(pair, None);
        Track::new(e, axis, median(all.clone()), all)
    };
    while tracks.len() >= 2 {
        let margin = e.narrow.max(2. * e.snap);
        let Some((i, t)) = [0, tracks.len() - 2].into_iter().find_map(|i| {
            let pair = &tracks[i..i + 2];
            if !narrow(pair, centers, e.narrow)
                || pair[1].coordinate > margin && extent - pair[0].coordinate > margin
                || pair[0].distinct(&pair[1])
            {
                return None;
            }
            let t = merged(pair);
            (t.span() <= e.narrow && t.cover(0., separator) >= COVER).then_some((i, t))
        }) else {
            break;
        };
        tracks.splice(i..i + 2, [t]);
        outer += 1;
    }
    while (axis == V || e.exact_ys <= 3) && tracks.len() > minimum {
        let Some(i) = tracks.windows(2).position(|p| {
            narrow(p, centers, e.narrow)
                && !(axis == H && p.iter().all(|t| t.cover(0., separator) > 0.))
        }) else {
            break;
        };
        let t = merged(&tracks[i..i + 2]);
        if t.span() > e.narrow {
            return Err("canonical_alias");
        }
        tracks.splice(i..i + 2, [t]);
    }
    let mut seen = HashSet::new();
    if tracks
        .iter()
        .flat_map(|t| &t.indices)
        .any(|i| !seen.insert(i))
    {
        return Err("canonical_alias");
    }
    Ok((tracks, outer))
}
pub(super) struct Tracks<'a> {
    pub x: Vec<Track>,
    pub y: Vec<Track>,
    pub cols: usize,
    pub rows: usize,
    pub e: &'a Evidence,
}
impl<'a> Tracks<'a> {
    /// 分别按原始轨道和剔除短横线的轨道推断网格，限制每一轴和总原子格数。
    pub fn build(
        e: &'a Evidence,
        t: &Text,
        inferred: &rules::Inferred,
        supported: bool,
        d: &mut Diagnostic,
    ) -> Choice<Self> {
        let (xs, ys) = (&inferred.x, &inferred.y);
        record!(d, "raw_fragment_count", e.count);
        record!(
            d,
            "track_hypothesis",
            if supported { "supported" } else { "raw" }
        );
        record!(d, "evidence_halo", e.halo);
        record!(d, "removed_horizontal_tracks", &inferred.removed);
        record!(d, "inferred_tracks", json!({"x":xs.len(),"y":ys.len()}));
        if !e.lines && !repeated(e, xs, ys) {
            return Err("rect_lattice");
        }
        let centers = |i: usize| {
            t.glyphs
                .iter()
                .map(|g| geo::center(g.bbox)[i])
                .collect::<Vec<_>>()
        };
        let (cx, cy) = (centers(0), centers(1));
        let (x, nx) = canonical(e, xs, &cx, V)?;
        let (y, ny) = canonical(e, ys, &cy, H)?;
        record!(d, "canonical_tracks", &x);
        record!(d, "canonical_y_tracks", &y);
        record!(d, "outer_track_collapses", json!({"x":nx,"y":ny}));
        if x.windows(2).any(|p| narrow(p, &cx, e.narrow))
            || !x.is_empty()
                && y.windows(2).any(|p| {
                    narrow(p, &cy, e.narrow)
                        && p.iter()
                            .all(|t| t.cover(x[0].coordinate, x[x.len() - 1].coordinate) >= COVER)
                })
        {
            return Err("remaining_narrow_track");
        }
        if x.len() > MAX_TRACKS
            || y.len() > MAX_TRACKS
            || x.len() < 2
            || y.len() < 2
            || x.len() < 3 && y.len() < 3
            || !e.lines && (x.len() < 3 || y.len() < 3)
        {
            return Err("track_count");
        }
        let (rows, cols) = (y.len() - 1, x.len() - 1);
        record!(d, "grid", json!({"rows":rows,"cols":cols}));
        if rows * cols > MAX_CELLS {
            return Err("atomic_cell_limit");
        }
        let tracks = Self {
            x,
            y,
            rows,
            cols,
            e,
        };
        tracks.verify_bands(t, d)?;
        Ok(tracks)
    }
}

/// 将合成轨道恢复成正式线段覆盖证据，直接调用物理行的密集基线判据。
#[cfg(feature = "validation")]
pub(crate) fn dense_rows(q: &Value) -> Value {
    use crate::validation::decode;
    let rules = q["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            (
                if r["orientation"] == "vertical" { V } else { H },
                decode(&r["coordinate"]),
                decode(&r["start"]),
                decode(&r["end"]),
            )
        })
        .collect::<Vec<_>>();
    let e = Evidence {
        count: rules.len(),
        rules,
        inferred: Default::default(),
        snap: decode(&q["snap_tolerance"]),
        halo: 0.,
        narrow: 0.,
        exact_ys: 0,
        lines: true,
        size: [0., 0.],
    };
    let xs: Vec<f64> = decode(&q["x_tracks"]);
    let ys: Vec<f64> = decode(&q["y_tracks"]);
    let x = xs
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            let aliases = if q["canonical_x_tracks"].is_array() {
                let a = &q["canonical_x_tracks"][i];
                assert_eq!(decode::<f64>(&a["coordinate"]), v);
                decode(&a["aliases"])
            } else {
                vec![v]
            };
            Track::new(&e, V, v, aliases)
        })
        .collect();
    let y = ys.iter().map(|&v| Track::new(&e, H, v, vec![v])).collect();
    let grid = Tracks {
        x,
        y,
        cols: xs.len() - 1,
        rows: ys.len() - 1,
        e: &e,
    };
    json!(grid.dense(&decode(&q["text"])))
}
