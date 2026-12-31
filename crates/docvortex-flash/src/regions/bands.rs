//! 以横线首尾定义候选，按同一走廊的稳定列、填色、跨列正文和上下接近度筛选。
use super::*;
use docvortex_core::{
    columns::Columns,
    table_candidates::{RuleCandidates, repeated_fill_bands},
};
use std::rc::Rc;
pub(crate) type Edge = (Box4, Box4, bool, f64, bool);
/// 保留编号的层级信息，识别表号紧贴中文题名的情况。
pub(crate) fn numbered(fs: &[Fragment], captions: &[Fragment]) -> Vec<(Box4, String)> {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:table|tab\.?|表格?)\s*[.:：–—-]?\s*(\d+(?:[.．‑–－-]\d+)*|[ivxlcdm]+|[一二三四五六七八九十百]+)(.*)$").unwrap()
    });
    static JOINED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^表格?\s*\d+(?:[.．‑–－-]\d+)*[\u{3400}-\u{9fff}]").unwrap());
    captions
        .iter()
        .chain(fs.iter().filter(|f| {
            JOINED.is_match(f.line.text.trim_matches(ucd::is_space))
                && !captions.iter().any(|c| std::ptr::eq(c.line, f.line))
        }))
        .filter_map(|f| {
            let m = LABEL.captures(f.line.text.trim_matches(ucd::is_space))?;
            if ucd::is_lower(
                m[2].trim_matches([' ', '.', ':', '：', '—', '–', '-'])
                    .chars()
                    .next()?,
            ) {
                return None;
            }
            Some((
                f.b,
                m[1].to_lowercase()
                    .replace(['．', '‑', '–', '－', '-'], "."),
            ))
        })
        .collect()
}
/// 多表共用横线跨度时，由独立编号、至少三条边和未被竖线封闭的空白共同确定切口。
fn separate(v: &View, groups: Vec<Vec<Rule>>, edges: &mut Vec<Edge>) -> Vec<Vec<Rule>> {
    if !groups.iter().any(|g| g.len() >= 6) {
        return groups;
    }
    separate_numbered(groups, numbered(&v.fs, &v.captions), &v.axes, v.em, edges)
}
/// 复用已转正的题号和轴线判断分表切口，原地保留每个切口的图注归属证据。
pub(crate) fn separate_numbered(
    groups: Vec<Vec<Rule>>,
    labels: Vec<(Box4, String)>,
    axes: &[Rule],
    em: f64,
    edges: &mut Vec<Edge>,
) -> Vec<Vec<Rule>> {
    if labels.iter().map(|p| &p.1).collect::<HashSet<_>>().len() < 2 {
        return groups;
    }
    let mut result = vec![];
    for g in groups {
        let n = g.len();
        if n < 6 {
            result.push(g);
            continue;
        }
        let (first, last) = (g[0].bbox, g[n - 1].bbox);
        let mut anchors = [vec![], vec![]];
        for &(b, ref number) in &labels {
            if b[0] < first[0] - em || b[2] > first[2] + em {
                continue;
            }
            let k = g.partition_point(|r| r.y() <= cy(b));
            if k > 0 && k < n {
                let (t, d) = (g[k - 1].bbox[3], g[k].bbox[1]);
                if b[1] < t
                    || b[3] > d
                    || axes.iter().any(|r| {
                        r.orientation == Orientation::Vertical
                            && r.x() >= first[0] - em
                            && r.x() <= last[2] + em
                            && r.bbox[1] <= t + 0.2 * em
                            && r.bbox[3] >= d - 0.2 * em
                    })
                {
                    continue;
                }
            }
            if k < n && (0.0..=2. * em).contains(&(g[k].bbox[1] - b[3])) {
                anchors[0].push((k, number, b))
            }
            if k > 0 && (0.0..=2. * em).contains(&(b[1] - g[k - 1].bbox[3])) {
                anchors[1].push((k, number, b))
            }
        }
        let mut cuts = BTreeSet::from([0, n]);
        for (above, mut a) in [true, false].into_iter().zip(anchors) {
            a.sort_by(|l, r| l.partial_cmp(r).unwrap());
            let outside = if above {
                a.first().is_some_and(|t| t.0 == 0)
            } else {
                a.last().is_some_and(|t| t.0 == n)
            };
            for &[(i, a, l), (j, b, r)] in a.array_windows::<2>() {
                if a == b || j - i < 3 || if above { n - j < 3 } else { i < 3 } {
                    continue;
                }
                cuts.extend([i, j]);
                for (k, label) in [(i, l), (j, r)] {
                    edges.push((
                        label,
                        g[if above { k } else { k - 1 }].bbox,
                        above,
                        em,
                        outside,
                    ))
                }
            }
        }
        let mut last = 0;
        for k in cuts.into_iter().skip(1) {
            result.push(g[last..k].to_vec());
            last = k
        }
    }
    result
}
pub(super) struct Corridor<'a> {
    pub rows: Vec<Row<'a>>,
    bounds: Vec<(Box4, f64)>,
    prepared: RuleCandidates,
    notes: std::cell::OnceCell<notes::Notes<'a>>,
}
/// 裁掉走廊之外的片段后先计算准入中心，再排除图像和其他确认的表格。
fn clip<'a>(r: &Row<'a>, b: Box4, excluded: &[Box4]) -> Option<(Row<'a>, f64)> {
    let mut row = r.clip(b, 0.)?;
    let gate = row.center;
    if !excluded.is_empty() {
        row.fragments
            .retain(|f| !excluded.iter().any(|&v| geo::contains(v, geo::center(f.b))));
        row = Row::regroup(row.fragments, row.visual)?
    }
    Some((row, gate))
}
/// 独立封闭网格不需要枚举所有横线区间，直接返回闭区间内的行。
pub(super) fn inside<'a>(rows: &[Row<'a>], b: Box4, excluded: &[Box4]) -> Vec<Row<'a>> {
    rows.iter()
        .filter(|r| r.bbox[1] <= b[3] && r.bbox[3] >= b[1])
        .filter_map(|r| clip(r, b, excluded))
        .filter(|(_, y)| (b[1]..=b[3]).contains(y))
        .map(|t| t.0)
        .collect()
}
/// 构造与共享规则引擎一致的连续区间索引。
fn index<'a, 'b: 'a>(rows: impl Iterator<Item = &'a Row<'b>>, rules: &[Rule]) -> RuleCandidates {
    RuleCandidates::new(
        rules.iter().map(Rule::y).collect(),
        rows.map(|r| (r.center, r.fragments.len(), r.bbox, r.indices().collect()))
            .collect(),
    )
    .expect("finite page geometry")
}
impl<'a> Corridor<'a> {
    /// 同一左右边界的候选共享完整行、中心、区间和标记列。
    fn new(v: &View<'a>, b: Box4, excluded: &[Box4], rules: &[Rule]) -> Self {
        let (rows, bounds): (Vec<_>, Vec<_>) = v
            .rows
            .iter()
            .filter_map(|r| clip(r, b, excluded).map(|(row, y)| (row, (r.bbox, y))))
            .unzip();
        let prepared = index(rows.iter(), rules);
        Self {
            rows,
            bounds,
            prepared,
            notes: std::cell::OnceCell::new(),
        }
    }
    /// 结合原行纵向交叠和排除图元之前的裁剪中心选取行。
    fn select(&self, b: Box4) -> Vec<usize> {
        self.bounds
            .iter()
            .enumerate()
            .filter(|(_, (p, y))| p[1] <= b[3] && p[3] >= b[1] && (b[1]..=b[3]).contains(y))
            .map(|(i, _)| i)
            .collect()
    }
}
pub(super) struct Draft<'a> {
    pub corridor: Rc<Corridor<'a>>,
    pub indices: Vec<usize>,
    pub boundary: [Rule; 2],
    pub caption: Option<&'a Item>,
    pub score: f64,
    pub angle: i32,
    pub em: f64,
}
impl<'a> Draft<'a> {
    /// 共享走廊上的行保持分段算法给出的实际次序。
    pub fn rows(&self) -> impl Iterator<Item = &Row<'a>> {
        self.indices.iter().map(|&i| &self.corridor.rows[i])
    }
    /// 横线组成的边界不随片段认领扩张。
    pub fn bounds(&self) -> Box4 {
        geo::union_pair(self.boundary[0].bbox, self.boundary[1].bbox)
    }
    /// 确认保留后才生成所有成员和图注。
    pub fn materialize(&self, v: &View<'a>) -> Candidate {
        notes::expand(
            v,
            self.bounds(),
            self.rows(),
            self.caption,
            self.corridor.notes.get().unwrap(),
            self.score,
        )
    }
    #[cfg(feature = "validation")]
    /// 对照上游候选原始分数、来源行与题注。
    pub fn project(&self) -> serde_json::Value {
        serde_json::json!({"angle":self.angle,"boundaries":self.boundary.map(|r|r.bbox),"rows":self.rows().map(|r|r.indices().collect::<Vec<_>>()).collect::<Vec<_>>(),"caption":self.caption.map(|c|c.source_index),"has_notes":self.corridor.notes.get().unwrap().any,"score":self.score})
    }
}
/// 按左右锚点增量归并列，使用补偿求和兼容 Python 3.12 及之后的浮点累计。
pub(super) fn columns(rows: &[&Row], em: f64) -> (usize, f64) {
    let parts = rows
        .iter()
        .map(|r| r.fragments.iter().map(|f| (f.b[0], f.b[2])).collect())
        .collect::<Vec<_>>();
    Columns::new(true)
        .extend(&parts, 3f64.max(em * 0.75))
        .unwrap_or((0, 0.))
}
/// 两列描述单元的第二列允许多行折返，续行不能跨到其他列。
fn description(rows: &[&Row], h: f64) -> bool {
    if rows.len() < 3 || rows[0].fragments.len() != 2 {
        return false;
    }
    let [l, r] = std::array::from_fn(|i| rows[0].fragments[i].b);
    width(l) <= 0.45 * (r[2] - l[0])
        && r[0] - l[2] >= 0.5 * h
        && rows.windows(2).all(|a| {
            let n = a[1];
            n.center - a[0].center <= 2. * h
                && n.fragments.len() == 1
                && (n.fragments[0].b[0] - r[0]).abs() <= 0.75 * h
                && n.fragments[0].b[2] <= r[2] + h
        })
}
/// 特别高的两条横线间必须有足够多的稳定列，防止正文段被夹入表体。
fn compatible(groups: Vec<Vec<usize>>, minimum: &[usize], rows: &[Row], em: f64) -> bool {
    if minimum.is_empty() {
        return true;
    }
    let mut max = 0;
    let mut min = usize::MAX;
    for (ids, &required) in groups.into_iter().zip(minimum) {
        let mut rs = ids.iter().map(|&i| &rows[i]).collect::<Vec<_>>();
        let (count, coverage) = if description(&rs, em) {
            (2, 1.)
        } else {
            rs.retain(|r| r.fragments.len() >= 2);
            columns(&rs, em)
        };
        max = max.max(count);
        if required > 0 {
            if rs.len() < required || coverage < 0.5 {
                return false;
            }
            min = min.min(count)
        }
    }
    min >= 2.max(max / 2)
}
/// 合并覆盖八成以上高度的竖边，要求左右边缘与横线端点同时吻合。
fn compact(rows: &[&Row], n: usize, axes: &[Rule], b: Box4, em: f64) -> usize {
    let h = height(b).max(0.1);
    if rows.len() != 2 || n < 3 || h > 6. * em {
        return 0;
    }
    let raw = axes
        .iter()
        .filter(|r| {
            r.orientation == Orientation::Vertical
                && geo::axis_overlap(r.bbox, b, 1, false) / h >= 0.8
                && height(r.bbox) >= 0.8 * h
                && (b[0] - em..=b[2] + em).contains(&r.x())
        })
        .map(Rule::x)
        .collect();
    let tracks = rules::clusters(raw, 1f64.max(0.1 * em));
    if tracks.len() < 3 {
        return 0;
    }
    let mut sides = [0usize; 2];
    for (target, i) in sides.iter_mut().zip([0, 2]) {
        *target = (0..tracks.len())
            .min_by(|&a, &c| {
                (tracks[a] - b[i])
                    .abs()
                    .total_cmp(&(tracks[c] - b[i]).abs())
            })
            .unwrap();
        if (tracks[*target] - b[i]).abs() > 1.5f64.max(0.25 * em) {
            return 0;
        }
    }
    if sides[1] < sides[0] + 2 {
        return 0;
    }
    let tracks = &tracks[sides[0]..=sides[1]];
    let mut seen = [HashSet::new(), HashSet::new()];
    for (ids, r) in seen.iter_mut().zip(rows) {
        for f in &r.fragments {
            let x = cx(f.b);
            let mut columns = tracks
                .windows(2)
                .enumerate()
                .filter(|(_, q)| q[0] <= x && x <= q[1]);
            let Some((col, _)) = columns.next() else {
                return 0;
            };
            if columns.next().is_some() || !ids.insert(col) {
                return 0;
            }
        }
        if ids.len() < 2 {
            return 0;
        }
    }
    if seen[0].intersection(&seen[1]).count() < 2 {
        0
    } else {
        tracks.len() - 1
    }
}
/// 连续分段必须贴近上下界并覆盖规则线宽度的充分比例。
fn reaches(rows: &[&Row], b: Box4, em: f64) -> bool {
    if rows.is_empty()
        || rows[0].bbox[1] - b[1] > 2.5 * em
        || b[3] - rows.last().unwrap().bbox[3] > 2.5 * em
    {
        return false;
    }
    let rect = union(rows.iter().map(|r| r.bbox)).unwrap();
    let w = width(b).max(0.1);
    let rw = width(rect).max(0.1);
    geo::axis_overlap(rect, b, 0, false) / w.min(rw) >= 0.9 && rw >= (8. * em).max(0.25 * w)
}
struct Interval<'a> {
    b: Box4,
    rules: &'a [Rule],
    em: f64,
    axes: &'a [Rule],
    captioned: bool,
    filled: usize,
    vertical: bool,
}
impl Interval<'_> {
    /// 排除有明显双栏正文占比的候选，允许小型全框表格及有明确表题的紧凑网格。
    fn score(&self, rows: &[&Row]) -> Option<(usize, usize, usize, f64)> {
        let dense = rows
            .iter()
            .copied()
            .filter(|r| r.fragments.len() >= 2)
            .collect::<Vec<_>>();
        let ratio = dense.len() as f64 / rows.len() as f64;
        if dense.len() < 2 || ratio < 0.2 {
            return None;
        }
        let (mut stable, coverage) = columns(&dense, self.em);
        if dense.len() == 2 {
            let compact = if rows.len() == 2 {
                compact(&dense, self.rules.len(), self.axes, self.b, self.em)
            } else {
                0
            };
            if compact > 0 {
                stable = compact
            } else if !self.captioned || stable < 3 {
                return None;
            }
        }
        if stable < 2 || coverage < 0.5 {
            return None;
        }
        if stable == 2 && self.filled < 2 && !self.vertical && ratio >= 0.55 {
            let w = width(self.b).max(0.1);
            let occupied = dense
                .iter()
                .map(|r| table::grid::sum(r.fragments.iter().map(|f| width(f.b))) / w)
                .collect();
            if median(occupied) >= 0.75 {
                return None;
            }
        }
        reaches(rows, self.b, self.em).then_some((rows.len(), dense.len(), stable, coverage))
    }
}
/// 使用预建的连续区间，走廊中有空洞才为实际选中成员建立局部索引。
fn choose(
    v: &View,
    c: &Corridor,
    g: &[Rule],
    start: usize,
    b: Box4,
    captioned: bool,
    fills: &[Box4],
) -> Option<(Vec<usize>, f64)> {
    let selected = c.select(b);
    if selected.len() < 2 {
        return None;
    }
    let em = v.em;
    let consecutive = selected[0] + selected.len() == selected.last().unwrap() + 1;
    let local;
    let (prepared, i, j, k) = if consecutive {
        (
            &c.prepared,
            selected[0],
            selected[0] + selected.len(),
            start,
        )
    } else {
        local = index(selected.iter().map(|&i| &c.rows[i]), g);
        (&local, 0, selected.len(), 0)
    };
    let translate = |id: usize| if consecutive { id } else { selected[id] };
    if !captioned {
        let (mut groups, accepted) = prepared.partition(i, j, k, g.len(), em).ok()?;
        if !accepted {
            return None;
        }
        let minimum = prepared.minimum_rows(k, g.len(), em).ok()?;
        if !consecutive {
            for id in groups.iter_mut().flatten() {
                *id = translate(*id)
            }
        }
        if !compatible(groups, &minimum, &c.rows, em) {
            return None;
        }
    }
    let filled = repeated_fill_bands(fills, b, em);
    let vertical = v.axes.iter().any(|r| {
        r.orientation == Orientation::Vertical
            && (b[0] - em..=b[2] + em).contains(&r.x())
            && height(r.bbox) >= (4. * em).max(0.5 * height(b))
            && geo::axis_overlap(r.bbox, b, 1, true) >= 0.8
    });
    let interval = Interval {
        b,
        rules: g,
        em,
        axes: &v.axes,
        captioned,
        filled,
        vertical,
    };
    let mut best = None;
    for mut group in prepared.segments(i, j, em).ok()? {
        if !consecutive {
            for id in &mut group {
                *id = translate(*id)
            }
        }
        let rows = group.iter().map(|&i| &c.rows[i]).collect::<Vec<_>>();
        if let Some(key) = interval.score(&rows)
            && best.as_ref().is_none_or(|(k, _)| key > *k)
        {
            best = Some((key, group))
        }
    }
    best.map(|((_, dense, cols, _), ids)| (ids, (2 + dense + cols + filled.min(8)) as f64))
}
/// 不重复计算同一横向范围的注释和列几何，按首条、末条横线的稳定顺序产生草稿。
pub(super) fn drafts<'a>(
    v: &View<'a>,
    s: &Source,
    excluded: &[Box4],
    edges: &mut Vec<Edge>,
) -> Vec<Draft<'a>> {
    let em = v.em;
    let groups = rules::long_rules(&v.axes, em, None, None);
    if groups.is_empty() {
        return vec![];
    }
    let fills = s
        .snap
        .paths
        .iter()
        .filter(|p| p.form_depth == 0 && p.fill_visible)
        .map(|p| geo::rotate(p.bbox, s.size, v.angle))
        .collect::<Vec<_>>();
    let mut out = vec![];
    for g in separate(v, groups, edges) {
        let mut cache = HashMap::new();
        for i in 0..g.len() {
            for j in i + 1..g.len() {
                let b = geo::union_pair(g[i].bbox, g[j].bbox);
                let key = [b[0].to_bits(), b[2].to_bits()];
                let c = cache
                    .entry(key)
                    .or_insert_with(|| Rc::new(Corridor::new(v, b, excluded, &g)));
                let caption = v.caption(b);
                let small = caption.is_some() && j - i >= 2 && height(b) <= 0.15 * v.size()[1];
                if let Some((indices, score)) = choose(v, c, &g[i..=j], i, b, small, &fills) {
                    c.notes.get_or_init(|| notes::Notes::new(v, b));
                    out.push(Draft {
                        corridor: c.clone(),
                        indices,
                        boundary: [g[i], g[j]],
                        caption,
                        score,
                        angle: v.angle,
                        em,
                    });
                }
            }
        }
    }
    out
}

/// 用原测试实际划定的候选和外部闭合网格复现正文冲突，按输入身份保留未被剔除的候选。
#[cfg(feature = "validation")]
pub(crate) fn inspect_prose(s: &Source, query: &serde_json::Value) -> serde_json::Value {
    use crate::validation::decode;
    use serde_json::json;
    let raw = query["candidates"].as_array().unwrap();
    let mut grids = vec![];
    let mut drafts = vec![];
    let mut positions = BTreeMap::new();
    let line = |id: i64| s.lines.iter().find(|l| l.source_index == id).unwrap();
    for (i, d) in raw.iter().enumerate() {
        if d.get("context").is_none() {
            grids.push(decode(d));
            continue;
        }
        let boundary: [Rule; 2] = std::array::from_fn(|n| {
            let b: Box4 = decode(&d["boundaries"][n]["bbox"]);
            Rule {
                bbox: b,
                original_bbox: b,
                orientation: Orientation::Horizontal,
                width: height(b),
            }
        });
        let rows = d["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let fragments = r["fragments"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|f| Fragment {
                        line: line(decode(&f["line_index"])),
                        b: decode(&f["local_bbox"]),
                    })
                    .collect();
                Row {
                    fragments,
                    center: decode(&r["center_y"]),
                    bbox: decode(&r["bbox"]),
                    visual: decode(&r["visual_row_id"]),
                }
            })
            .collect::<Vec<_>>();
        let corridor = Rc::new(Corridor {
            bounds: rows.iter().map(|r| (r.bbox, r.center)).collect(),
            prepared: index(rows.iter(), &boundary),
            rows,
            notes: Default::default(),
        });
        positions.insert(Rc::as_ptr(&corridor), i);
        drafts.push(Draft {
            indices: (0..corridor.rows.len()).collect(),
            corridor,
            boundary,
            caption: d["caption"].get("source_index").map(|id| line(decode(id))),
            score: decode(&d["score"]),
            angle: decode(&d["context"]["angle"]),
            em: decode(&d["context"]["median_height"]),
        });
    }
    prose::filter(s, &mut drafts, &grids);
    let kept = drafts
        .iter()
        .map(|d| positions[&Rc::as_ptr(&d.corridor)])
        .collect::<HashSet<_>>();
    let result = raw
        .iter()
        .enumerate()
        .filter_map(|(i, d)| (d.get("context").is_none() || kept.contains(&i)).then_some(d))
        .collect::<Vec<_>>();
    json!({"candidates":raw,"value":result})
}
